//! The ADS-B adapter: noise from NACp and NACv, and gating that is oa-truth's.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_adsb::{
    reports_push, Reports, Row, F_ALT_GEOM, F_STALE, NONE_I32, NONE_U16, NONE_U8, ROW_EMPTY,
};
use oa_track::adsb::{
    adsb_measurements, adsb_measurements_with_cache, adsb_measurements_with_cache_indexed,
    check_adsb_config, AdsbConfig, AdsbQualityCache, LIVE_ADSB_CONFIG,
};
use oa_track::params::{NACV_BOUND_VEL_SIGMA_MPS, NACV_VEL_SIGMA_MPS};
use oa_track::scoring::{interval_stats, scoring_config, IntervalStats, SCORE_DROP_AFTER_NS};
use oa_track::{M_ALT_GEOMETRIC, M_HAS_VEL, M_LOW_QUALITY};
use oa_truth::{build_truth, DEFAULT_CONFIG, REMOVE_NAMES};

const S95: f64 = 2.447_746_830_680_816;

fn row(t_s: i64, icao: u32, lat: f64, lon: f64) -> Row {
    Row {
        time_ns: t_s * 1_000_000_000,
        icao,
        lat_e7: (lat * 1.0e7) as i32,
        lon_e7: (lon * 1.0e7) as i32,
        baro_alt_ft: 35_000,
        gs_dkt: 4500,
        track_ddeg: 900,
        vrate_fpm: 0,
        nic: 8,
        nac_p: 9,
        nac_v: 2,
        sil: 3,
        version: 2,
        source: 0,
        ..ROW_EMPTY
    }
}

/// The adapter with the NACv-bound velocity noise (the behaviour before the calibrated table):
/// the tests of the bound arithmetic below pin it, and prove the table is the only change.
fn bound_cfg() -> AdsbConfig {
    AdsbConfig {
        vel_sigma_mps: NACV_BOUND_VEL_SIGMA_MPS,
        ..AdsbConfig::default()
    }
}

fn reports(rows: &[Row]) -> Reports {
    let mut r = Reports::default();
    for x in rows {
        reports_push(&mut r, x);
    }
    r
}

// REQ: OA-TRK-018
#[test]
fn measurement_noise_comes_from_nacp_and_nacv() {
    let rows = vec![row(0, 0xABCDEF, 41.9, -88.3)];
    let (m, s) = adsb_measurements(&reports(&rows), &bound_cfg());
    assert_eq!((s.rows_in, s.passed), (1, 1));
    let m = m[0];
    // NACp 9: 95 % bound 30 m, per-axis sigma 30 / 2.448.
    let sigma = 30.0 / S95;
    assert!((f64::from(m.pos_cov_m2[0]) - sigma * sigma).abs() < 0.01);
    assert_eq!((m.pos_cov_m2[0], m.pos_cov_m2[1]), (m.pos_cov_m2[2], 0.0));
    // NACv 2: 3 m/s bound.
    assert!(m.flags & M_HAS_VEL != 0);
    assert!((f64::from(m.vel_cov_m2s2[0]) - (3.0 / S95).powi(2)).abs() < 1e-4);
    // 450 kt on track 90 degrees: east 231.5 m/s, north about 0.
    assert!(
        (f64::from(m.vel_east_mps) - 231.5).abs() < 0.1 && f64::from(m.vel_north_mps).abs() < 0.1
    );
    assert_eq!(
        (m.alt_ft, m.alt_quant_ft, m.addr, m.toa_ns),
        (35_000, 25, 0xABCDEF, 0)
    );
    // The values of every NACp (DO-260B bounds).
    for (nacp, bound) in [(8u8, 92.6), (9, 30.0), (10, 10.0), (11, 3.0)] {
        let mut r = row(0, 1, 41.9, -88.3);
        r.nac_p = nacp;
        let (m, _) = adsb_measurements(&reports(&[r]), &bound_cfg());
        assert!(
            (f64::from(m[0].pos_cov_m2[0]) - (bound / S95).powi(2)).abs()
                < 0.01 * (bound / S95).powi(2) + 1e-3
        );
    }
}

// Kills dropping the input row index during quality filtering and rejoining on duplicate geometry.
// REQ: OA-TRK-018
#[test]
fn indexed_measurements_keep_the_surviving_duplicate_row_identity() {
    let mut stale = row(10, 0xABCDEF, 41.9, -88.3);
    stale.flags |= F_STALE;
    let mut ground_without_quality = row(10, 0xABCDEF, 41.9, -88.3);
    ground_without_quality.flags |= oa_adsb::F_GROUND;
    ground_without_quality.nac_p = NONE_U8;
    ground_without_quality.nic = NONE_U8;
    ground_without_quality.sil = NONE_U8;
    ground_without_quality.version = NONE_U8;
    ground_without_quality.nac_v = NONE_U8;
    let good = row(10, 0xABCDEF, 41.9, -88.3);
    let mut quality = AdsbQualityCache::default();

    let (indexed, stats) = adsb_measurements_with_cache_indexed(
        &reports(&[stale, ground_without_quality, good]),
        &AdsbConfig::default(),
        &mut quality,
    );

    assert_eq!(
        indexed.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
        vec![2]
    );
    let (index, measurement) = indexed.first().expect("fresh duplicate is emitted");
    assert_eq!(*index, 2);
    assert_eq!(measurement.addr, good.icao);
    assert_eq!(measurement.toa_ns, good.time_ns);
    assert_eq!(
        (measurement.lat_e7, measurement.lon_e7),
        (good.lat_e7, good.lon_e7)
    );
    assert_ne!(measurement.flags & M_HAS_VEL, 0);
    assert_eq!(stats.removed[oa_truth::REM_STALE], 1);
    assert_eq!(stats.removed[oa_truth::REM_NO_QUALITY], 1);
}

// REQ: OA-TRK-019
#[test]
fn quality_carry_forward_defaults_and_geometric_altitude() {
    let mut a = row(0, 5, 41.9, -88.3);
    let mut b = row(10, 5, 41.9, -88.2);
    let mut c = row(100, 5, 41.9, -88.1);
    // The second and third rows carry no quality fields: the second inherits within 60 s, the
    // third is too late and fails like truth's no_quality_in_age.
    for r in [&mut b, &mut c] {
        r.nac_p = NONE_U8;
        r.nic = NONE_U8;
        r.sil = NONE_U8;
        r.version = NONE_U8;
        r.nac_v = NONE_U8;
    }
    // Geometric altitude only on the first.
    a.baro_alt_ft = NONE_I32;
    a.geom_alt_ft = 35_100;
    let (m, s) = adsb_measurements(&reports(&[a, b, c]), &bound_cfg());
    assert_eq!((s.passed, s.removed[3]), (2, 1), "{s:?}");
    assert!(m[0].flags & M_ALT_GEOMETRIC != 0 && m[0].alt_ft == 35_100);
    // The second row's NACv was carried (2): sigma 3 / 2.448.
    assert!((f64::from(m[1].vel_cov_m2s2[0]) - (3.0 / S95).powi(2)).abs() < 1e-4);
    // A velocity with no NACv in age is used as NACv 1 (10 m/s bound), and counted.
    let mut d = row(0, 6, 41.9, -88.3);
    d.nac_v = NONE_U8;
    let (m, s) = adsb_measurements(&reports(&[d]), &bound_cfg());
    assert!((f64::from(m[0].vel_cov_m2s2[0]) - (10.0 / S95).powi(2)).abs() < 1e-3);
    assert_eq!(s.velocity_default_nacv, 1);
    // No ground speed: no velocity.
    let mut e = row(0, 7, 41.9, -88.3);
    e.gs_dkt = NONE_U16;
    let (m, _) = adsb_measurements(&reports(&[e]), &bound_cfg());
    assert_eq!(m[0].flags & M_HAS_VEL, 0);
}

// REQ: OA-TRK-286
#[test]
fn bounded_quality_cache_carries_across_frames_and_expires_for_refill() {
    let mut cache = AdsbQualityCache::new(1);
    assert_eq!(cache.len(), 0);
    assert!(cache.is_empty());
    let cfg = AdsbConfig {
        gates: oa_truth::TruthConfig {
            quality_carry_ms: 10_000,
            ..DEFAULT_CONFIG
        },
        ..AdsbConfig::default()
    };
    let first = row(1, 0x100001, 41.9, -88.3);
    let (measurements, stats) = adsb_measurements_with_cache(&reports(&[first]), &cfg, &mut cache);
    assert_eq!((measurements.len(), stats.passed), (1, 1));
    assert_eq!(cache.len(), 1);
    assert!(!cache.is_empty());

    // An equal timestamp is not a state regression: the row's own quality fields remain usable.
    // Kills changing the state-order boundary from `<` to `<=`.
    let mut equal_timestamp = row(1, 0x100001, 41.9, -88.25);
    equal_timestamp.nac_p = 8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[equal_timestamp]), &cfg, &mut cache);
    assert_eq!((measurements.len(), stats.passed), (1, 1));
    assert_eq!(stats.quality_state_order_refused, 0);

    let mut out_of_order = row(0, 0x100001, 41.9, -88.25);
    out_of_order.nac_p = NONE_U8;
    out_of_order.nic = NONE_U8;
    out_of_order.sil = NONE_U8;
    out_of_order.version = NONE_U8;
    out_of_order.nac_v = NONE_U8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[out_of_order]), &cfg, &mut cache);
    assert!(measurements.is_empty());
    assert_eq!(stats.quality_state_order_refused, 1);
    assert_eq!(cache.len(), 1);
    assert!(!cache.is_empty());

    let mut rejected_without_state = row(9, 0x100002, 41.9, -88.1);
    rejected_without_state.nac_p = NONE_U8;
    rejected_without_state.nic = NONE_U8;
    rejected_without_state.sil = NONE_U8;
    rejected_without_state.version = NONE_U8;
    rejected_without_state.nac_v = NONE_U8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[rejected_without_state]), &cfg, &mut cache);
    assert!(measurements.is_empty());
    assert_eq!(stats.removed[oa_truth::REM_NO_QUALITY], 1);
    assert_eq!(stats.quality_state_capacity_refused, 0);
    assert_eq!(cache.len(), 1);

    // oa-truth carries a held value inclusively through the configured age.
    let mut carried = row(11, 0x100001, 41.9, -88.2);
    carried.nac_p = NONE_U8;
    carried.nic = NONE_U8;
    carried.sil = NONE_U8;
    carried.version = NONE_U8;
    carried.nac_v = NONE_U8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[carried]), &cfg, &mut cache);
    assert_eq!((measurements.len(), stats.passed), (1, 1));
    assert_eq!(cache.len(), 1);
    assert!(!cache.is_empty());

    let mut other_without_quality = row(12, 0x100002, 41.9, -88.0);
    other_without_quality.nac_p = NONE_U8;
    other_without_quality.nic = NONE_U8;
    other_without_quality.sil = NONE_U8;
    other_without_quality.version = NONE_U8;
    other_without_quality.nac_v = NONE_U8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[other_without_quality]), &cfg, &mut cache);
    assert!(measurements.is_empty());
    assert_eq!(stats.removed[oa_truth::REM_NO_QUALITY], 1);
    assert_eq!(stats.quality_state_capacity_refused, 0);
    assert_eq!(cache.len(), 0);
    assert!(cache.is_empty());

    let refill = row(13, 0x100002, 41.9, -88.0);
    let (measurements, stats) = adsb_measurements_with_cache(&reports(&[refill]), &cfg, &mut cache);
    assert_eq!((measurements.len(), stats.passed), (1, 1));
    assert_eq!(stats.quality_state_capacity_refused, 0);
    assert_eq!(cache.len(), 1);
    assert!(!cache.is_empty());

    let mut carried_after_refill = row(23, 0x100002, 41.9, -87.9);
    carried_after_refill.nac_p = NONE_U8;
    carried_after_refill.nic = NONE_U8;
    carried_after_refill.sil = NONE_U8;
    carried_after_refill.version = NONE_U8;
    carried_after_refill.nac_v = NONE_U8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[carried_after_refill]), &cfg, &mut cache);
    assert_eq!((measurements.len(), stats.passed), (1, 1));
}

// REQ: OA-TRK-286
#[test]
fn quality_cache_order_and_inclusive_expiry_use_newest_held_field() {
    let cfg = AdsbConfig {
        gates: oa_truth::TruthConfig {
            quality_carry_ms: 10_000,
            ..DEFAULT_CONFIG
        },
        ..AdsbConfig::default()
    };
    let mut cache = AdsbQualityCache::new(1);
    let first = row(1, 0x100001, 41.9, -88.3);
    let (measurements, _) = adsb_measurements_with_cache(&reports(&[first]), &cfg, &mut cache);
    assert_eq!(measurements.len(), 1);

    let mut newest_nacp = row(6, 0x100001, 41.9, -88.2);
    newest_nacp.nac_p = 10;
    newest_nacp.nic = NONE_U8;
    newest_nacp.sil = NONE_U8;
    newest_nacp.version = NONE_U8;
    newest_nacp.nac_v = NONE_U8;
    let (measurements, _) =
        adsb_measurements_with_cache(&reports(&[newest_nacp]), &cfg, &mut cache);
    assert_eq!(measurements.len(), 1);

    let mut regressing_without_quality = row(5, 0x100001, 41.9, -88.1);
    regressing_without_quality.nac_p = NONE_U8;
    regressing_without_quality.nic = NONE_U8;
    regressing_without_quality.sil = NONE_U8;
    regressing_without_quality.version = NONE_U8;
    regressing_without_quality.nac_v = NONE_U8;
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[regressing_without_quality]), &cfg, &mut cache);
    assert!(measurements.is_empty());
    assert_eq!(stats.quality_state_order_refused, 1);
    assert_eq!(cache.len(), 1);

    let refill_at_newest_deadline = row(16, 0x100002, 41.9, -88.0);
    let (measurements, stats) =
        adsb_measurements_with_cache(&reports(&[refill_at_newest_deadline]), &cfg, &mut cache);
    assert_eq!(measurements.len(), 1);
    assert_eq!(stats.quality_state_capacity_refused, 1);
    assert_eq!(cache.len(), 1);
}

// REQ: OA-TRK-286
#[test]
fn a_geometric_flagged_altitude_passes_flagged_like_a_geometric_column() {
    // The readsb form: the altitude column is geometric (flag set), no barometric altitude.
    let mut flagged = row(0, 5, 41.9, -88.3);
    flagged.baro_alt_ft = NONE_I32;
    flagged.geom_alt_ft = 35_000;
    flagged.flags |= F_ALT_GEOM;
    // The same report with the flag clear and the geometric column set.
    let mut plain = flagged;
    plain.flags &= !F_ALT_GEOM;
    plain.icao = 6;
    let (m, s) = adsb_measurements(&reports(&[flagged, plain]), &AdsbConfig::default());
    assert_eq!(s.passed, 2, "{s:?}");
    for x in &m {
        assert!(
            x.flags & M_ALT_GEOMETRIC != 0 && x.alt_ft == 35_000,
            "{x:?}"
        );
    }
}

// REQ: OA-TRK-020
#[test]
fn gating_is_the_same_code_as_the_truth_builder() {
    // A mixed bag of rows over two aircraft, long enough that truth's own leg rules (jumps,
    // short legs) do not interfere; the adapter's removals by reason must equal truth's for the
    // reasons the two share.
    let mut rows = Vec::new();
    for k in 0..60i64 {
        for (icao, dlon) in [(0x100001u32, 0.0), (0x100002, 0.5)] {
            let mut r = row(k * 5, icao, 41.9 + k as f64 * 0.001, -88.3 + dlon);
            match (k + i64::from(icao & 7)) % 11 {
                1 => r.nac_p = 7,
                2 => r.nic = 6,
                3 => r.sil = 2,
                4 => r.version = 1,
                5 => r.flags |= F_STALE,
                6 => r.source = 3,
                7 => {
                    r.nac_p = NONE_U8;
                    r.nic = NONE_U8;
                }
                _ => {}
            }
            rows.push(r);
        }
    }
    let rep = reports(&rows);
    let (_, truth_stats) = build_truth(
        &rep,
        &oa_truth::TruthConfig {
            loo: false,
            ..DEFAULT_CONFIG
        },
    )
    .unwrap();
    let (m, s) = adsb_measurements(&rep, &AdsbConfig::default());
    for (k, name) in REMOVE_NAMES.iter().enumerate().take(8) {
        assert_eq!(s.removed[k], truth_stats.removed[k], "reason {name}");
    }
    let removed: u64 = s.removed.iter().sum();
    assert_eq!(s.passed + removed, s.rows_in);
    assert_eq!(m.len() as u64, s.passed);
    assert!(
        s.removed[..8].iter().filter(|&&c| c > 0).count() >= 6,
        "{s:?}"
    );
    // Output is in time order.
    assert!(m.windows(2).all(|w| w[0].toa_ns <= w[1].toa_ns));
}

// REQ: OA-TRK-339
#[test]
fn the_velocity_noise_comes_from_the_configured_table_by_nacv() {
    // The default is the calibrated table: a NACv-2 report gets its entry squared.
    let rows = vec![row(0, 0xABCDEF, 41.9, -88.3)];
    let (m, _) = adsb_measurements(&reports(&rows), &AdsbConfig::default());
    let want = (NACV_VEL_SIGMA_MPS[2] * NACV_VEL_SIGMA_MPS[2]) as f32;
    assert_eq!(m[0].vel_cov_m2s2, [want, 0.0, want]);
    // A configured table is used as given, whatever the NACv bound says.
    let cfg = AdsbConfig {
        vel_sigma_mps: [f64::INFINITY, 7.0, 0.5, 0.25, 0.125],
        ..AdsbConfig::default()
    };
    for (nacv, sigma) in [(1u8, 7.0f64), (2, 0.5), (3, 0.25), (4, 0.125)] {
        let mut r = row(0, 1, 41.9, -88.3);
        r.nac_v = nacv;
        let (m, _) = adsb_measurements(&reports(&[r]), &cfg);
        let v = (sigma * sigma) as f32;
        assert_eq!(m[0].vel_cov_m2s2, [v, 0.0, v], "NACv {nacv}");
    }
    // A velocity with no NACv takes the default NACv's entry.
    let mut d = row(0, 6, 41.9, -88.3);
    d.nac_v = NONE_U8;
    let (m, s) = adsb_measurements(&reports(&[d]), &cfg);
    assert_eq!(m[0].vel_cov_m2s2[0], 49.0);
    assert_eq!(s.velocity_default_nacv, 1);
    // The bound table is the old arithmetic exactly.
    for (k, b) in [(1usize, 10.0f64), (2, 3.0), (3, 1.0), (4, 0.3)] {
        assert_eq!(NACV_BOUND_VEL_SIGMA_MPS[k], b / S95);
    }
    // Every entry is positive and finite, and the table is accepted.
    assert!(check_adsb_config(&AdsbConfig::default()).is_ok());
    assert!(check_adsb_config(&bound_cfg()).is_ok());
    for sigma in NACV_VEL_SIGMA_MPS.iter().skip(1) {
        assert!(*sigma > 0.0 && sigma.is_finite());
    }
    // A bad entry is refused by the check, and the adapter does not use that velocity.
    for bad in [0.0, -1.0, f64::NAN] {
        let mut t = NACV_VEL_SIGMA_MPS;
        t[2] = bad;
        let cfg = AdsbConfig {
            vel_sigma_mps: t,
            ..AdsbConfig::default()
        };
        assert_eq!(check_adsb_config(&cfg), Err("vel_sigma_mps"));
        let (m, s) = adsb_measurements(&reports(&rows), &cfg);
        assert_eq!(
            (m[0].flags & M_HAS_VEL, s.velocity_refused, s.with_velocity),
            (0, 1, 0)
        );
    }
}

// REQ: OA-TRK-025
#[test]
fn the_scoring_configuration_comes_from_the_measured_intervals() {
    let mut r = Reports::default();
    // 10 s apart for one aircraft, 40 s for another.
    for k in 0..20 {
        reports_push(&mut r, &row(k * 10, 0x300001, 41.9, -88.3));
    }
    for k in 0..4 {
        reports_push(&mut r, &row(k * 40, 0x300002, 41.9, -88.3));
    }
    let (m, _) = adsb_measurements(&r, &AdsbConfig::default());
    let iv = interval_stats(&m).unwrap();
    assert_eq!(
        (iv.n, iv.p50_ns, iv.p90_ns, iv.p99_ns),
        (22, 10_000_000_000, 40_000_000_000, 40_000_000_000)
    );
    let c = scoring_config(&oa_track::DEFAULT_CONFIG, &iv);
    assert_eq!(c.expected_interval_ns, 10_000_000_000);
    assert_eq!(c.init_interval_ns, 40_000_000_000);
    assert_eq!(c.drop_after_ns, SCORE_DROP_AFTER_NS);
    assert_eq!(c.drop_after_ns, 120_000_000_000);
    assert!(interval_stats(&[]).is_none());
}

// Mutation: replace the same-address guard with an unconditional adjacent-gap match.
// The 24-second cross-address gap must not enter the 12/20-second distribution.
// REQ: OA-TRK-025
#[test]
fn interval_stats_excludes_positive_gaps_between_aircraft() {
    let (seed, _) = adsb_measurements(
        &reports(&[row(0, 0x300001, 41.9, -88.3)]),
        &AdsbConfig::default(),
    );
    let first = seed[0];
    let measurements = [
        oa_track::Measurement {
            addr: 0x300001,
            toa_ns: 0,
            ..first
        },
        oa_track::Measurement {
            addr: 0x300001,
            toa_ns: 12_000_000_000,
            ..first
        },
        oa_track::Measurement {
            addr: 0x300002,
            toa_ns: 36_000_000_000,
            ..first
        },
        oa_track::Measurement {
            addr: 0x300002,
            toa_ns: 56_000_000_000,
            ..first
        },
    ];

    assert_eq!(
        interval_stats(&measurements),
        Some(IntervalStats {
            n: 2,
            p50_ns: 12_000_000_000,
            p90_ns: 20_000_000_000,
            p99_ns: 20_000_000_000,
        })
    );
}

// REQ: OA-TRK-253
#[test]
fn interval_stats_survives_extreme_times() {
    let (m, _) = adsb_measurements(&reports(&[row(0, 1, 41.9, -88.3)]), &AdsbConfig::default());
    let first = m[0];
    let extremes = [
        oa_track::Measurement {
            toa_ns: i64::MIN,
            ..first
        },
        oa_track::Measurement {
            toa_ns: i64::MAX,
            ..first
        },
    ];
    assert!(interval_stats(&extremes).is_none());
}

// REQ: OA-TRK-025
#[test]
fn interval_limits_and_scoring_floors_are_exact() {
    let (one, _) = adsb_measurements(&reports(&[row(0, 1, 41.9, -88.3)]), &AdsbConfig::default());
    let first = one[0];
    let m = [0, 0, 120, 241].map(|seconds| oa_track::Measurement {
        toa_ns: seconds * 1_000_000_000,
        ..first
    });
    assert_eq!(
        interval_stats(&m),
        Some(IntervalStats {
            n: 1,
            p50_ns: 120_000_000_000,
            p90_ns: 120_000_000_000,
            p99_ns: 120_000_000_000,
        })
    );
    let c = scoring_config(
        &oa_track::DEFAULT_CONFIG,
        &IntervalStats {
            n: 1,
            p50_ns: 0,
            p90_ns: -1,
            p99_ns: 0,
        },
    );
    assert_eq!(
        (c.expected_interval_ns, c.init_interval_ns),
        (1_000_000_000, 1_000_000_000)
    );
    assert_eq!(c.out_capacity, 1 << 20);
}

/// One below-bar report per case, each at its own address so no quality is carried between them.
fn below_bar_rows() -> Vec<(&'static str, Row, f64)> {
    let mut cases = Vec::new();
    let mut add = |name: &'static str, addr: u32, edit: &dyn Fn(&mut Row), epu_m: f64| {
        let mut r = row(0, addr, 41.9, -88.3);
        edit(&mut r);
        cases.push((name, r, epu_m));
    };
    add("nacp7", 0x400001, &|r| r.nac_p = 7, 185.2);
    add("nic6", 0x400002, &|r| r.nic = 6, 30.0);
    add("sil2", 0x400003, &|r| r.sil = 2, 30.0);
    add("version1", 0x400004, &|r| r.version = 1, 30.0);
    add(
        "no_quality",
        0x400005,
        &|r| {
            r.nac_p = NONE_U8;
            r.nic = NONE_U8;
            r.sil = NONE_U8;
            r.version = NONE_U8;
        },
        926.0,
    );
    add("mlat", 0x400006, &|r| r.source = 5, 926.0);
    add("tisb", 0x400007, &|r| r.source = 3, 926.0);
    cases
}

// REQ: OA-TRK-020
#[test]
fn live_mode_tracks_every_below_bar_report_flagged_with_its_own_noise() {
    // Derivation: each case fails one clause of the 91.227 bar (NACp 7 < 8, NIC 6 < 7, SIL 2 < 3,
    // version 1 < 2, nothing printed, an MLAT source, a TIS-B source), so quality mode removes it
    // and live mode keeps it with M_LOW_QUALITY. Position sigma is the NACp table value over
    // 2.4477 per axis: NACp 7 is 185.2 m; NIC, SIL and version cases print NACp 9 (30 m); an
    // unknown accuracy and a non-ADS-B source take 926 m. The 95 % radius is 2.4477 * sigma.
    let cases = below_bar_rows();
    let rows: Vec<Row> = cases.iter().map(|(_, r, _)| *r).collect();
    let rep = reports(&rows);

    let (kept, s) = adsb_measurements(&rep, &AdsbConfig::default());
    assert_eq!(kept.len(), 0, "quality mode removes every case");
    assert_eq!(s.removed.iter().sum::<u64>(), 7);

    let (live, s) = adsb_measurements(&rep, &LIVE_ADSB_CONFIG);
    assert_eq!((s.passed, s.low_quality), (7, 7));
    assert_eq!(s.removed.iter().sum::<u64>(), 0);
    for (m, (name, _, epu_m)) in live.iter().zip(&cases) {
        assert!(m.flags & M_LOW_QUALITY != 0, "{name}");
        let radius = S95 * f64::from(m.pos_cov_m2[0]).sqrt();
        assert!(
            (radius - epu_m).abs() < 1e-3 * epu_m,
            "{name}: radius {radius}"
        );
    }
}

// REQ: OA-TRK-019
#[test]
fn live_mode_a_passing_report_carries_no_flag_and_unknown_velocity_is_ten_metres_per_second() {
    // Derivation: NACp 9, NIC 8, SIL 3, version 2, ADS-B source passes the bar: no flag, 30 m
    // bound. NACv 2 gives the calibrated table value; a report with no NACv in the carry age takes
    // UNKNOWN_VEL_SIGMA_MPS = 10 m/s per axis (variance 100), not NACv 1's calibrated 0.6142 m/s.
    let known = row(0, 0x400010, 41.9, -88.3);
    let mut unknown = row(0, 0x400011, 41.9, -88.3);
    unknown.nac_v = NONE_U8;
    let (m, s) = adsb_measurements(&reports(&[known, unknown]), &LIVE_ADSB_CONFIG);
    assert_eq!((s.passed, s.low_quality), (2, 0));
    assert_eq!(m[0].flags & M_LOW_QUALITY, 0);
    assert!((f64::from(m[0].vel_cov_m2s2[0]) - NACV_VEL_SIGMA_MPS[2].powi(2)).abs() < 1e-4);
    assert!((f64::from(m[1].vel_cov_m2s2[0]) - 100.0).abs() < 1e-3);
    assert_eq!((m[0].vel_lag_s, m[1].vel_lag_s), (1.0, 1.0));
    assert_eq!(s.velocity_default_nacv, 1);
}

// REQ: OA-TRK-019
#[test]
fn live_mode_takes_a_carried_nacp_and_a_stale_or_unlisted_source_by_the_rules() {
    // Derivation: a report with no NACp 30 s after one that printed NACp 10 uses the carried value
    // (10 m bound), still inside the 60 s carry; a stale row is tracked (flag F_STALE is not a
    // removal); a source 7 (mode_s) row with a valid position is tracked too, at the unknown
    // accuracy (926 m at 95 %) and flagged low quality, because it is not ADS-B.
    let mut first = row(0, 0x400020, 41.9, -88.3);
    let mut carried = row(30, 0x400020, 41.9, -88.3);
    carried.nac_p = NONE_U8;
    first.nac_p = 10;
    let mut stale = row(0, 0x400021, 41.9, -88.3);
    stale.flags |= F_STALE;
    let mut mode_s = row(0, 0x400022, 41.9, -88.3);
    mode_s.source = 7;
    let (m, s) = adsb_measurements(
        &reports(&[first, carried, stale, mode_s]),
        &LIVE_ADSB_CONFIG,
    );
    assert_eq!(s.passed, 4);
    assert_eq!(s.removed[oa_truth::REM_SOURCE], 0);
    let radius = |x: &oa_track::Measurement| S95 * f64::from(x.pos_cov_m2[0]).sqrt();
    let ms = m.iter().find(|x| x.addr == 0x400022).unwrap();
    assert!(
        (radius(ms) - 926.0).abs() < 0.01,
        "mode_s at the unknown accuracy"
    );
    assert_ne!(ms.flags & oa_track::M_LOW_QUALITY, 0);
    let later = m.iter().find(|x| x.toa_ns == 30_000_000_000).unwrap();
    assert!((radius(later) - 10.0).abs() < 0.01, "carried NACp 10");
    assert!(m.iter().any(|x| x.addr == 0x400021));
}

/// One report of the aircraft: time in s, source, NACv, and what else is changed in it.
type Said<'a> = (i64, u8, u8, &'a dyn Fn(&mut Row));

/// The reports `said` of one aircraft through `cfg`: the velocity variance of each that was
/// admitted, by time.
fn variances(cfg: &AdsbConfig, said: &[Said]) -> Vec<(i64, f64)> {
    let rows: Vec<Row> = said
        .iter()
        .map(|&(t_s, source, nac_v, edit)| {
            let mut r = row(t_s, 0x400030, 41.9, -88.3);
            (r.source, r.nac_v) = (source, nac_v);
            edit(&mut r);
            r
        })
        .collect();
    let (m, _) = adsb_measurements(&reports(&rows), cfg);
    m.iter()
        .map(|x| (x.toa_ns / 1_000_000_000, f64::from(x.vel_cov_m2s2[0])))
        .collect()
}

const ADSR: u8 = 2;
const TISB: u8 = 3;

// REQ: OA-TRK-019
#[test]
fn live_mode_keeps_the_accuracy_an_aircraft_states_in_a_rebroadcast_report_for_60_s() {
    // Derivation: ADS-R repeats the aircraft's own words. NACv 2 at 0 s stands at 30 s and at 60 s,
    // the carry's last second, and at 61 s nothing is stated: 100 (10 m/s squared). A direct report at 5 s
    // is served too, its position by the NACp 9 (30 m) of the rebroadcast one; the rebroadcast
    // report's own position keeps the bound of a source that is not ADS-B, 926 m.
    let table = NACV_VEL_SIGMA_MPS[2].powi(2);
    let plain: &dyn Fn(&mut Row) = &|_| {};
    let got = variances(
        &LIVE_ADSB_CONFIG,
        &[
            (0, ADSR, 2, plain),
            (30, ADSR, NONE_U8, plain),
            (60, ADSR, NONE_U8, plain),
            (61, ADSR, NONE_U8, plain),
        ],
    );
    assert_eq!(got.len(), 4);
    for (t_s, var) in &got[..3] {
        assert!((var - table).abs() < 1e-4, "{t_s} s: {var}");
    }
    assert!((got[3].1 - 100.0).abs() < 1e-3, "{}", got[3].1);

    let mut repeated = row(0, 0x400031, 41.9, -88.3);
    repeated.source = ADSR;
    let mut direct = row(5, 0x400031, 41.9, -88.3);
    (direct.nac_p, direct.nac_v) = (NONE_U8, NONE_U8);
    let (m, _) = adsb_measurements(&reports(&[repeated, direct]), &LIVE_ADSB_CONFIG);
    let radius = |x: &oa_track::Measurement| S95 * f64::from(x.pos_cov_m2[0]).sqrt();
    assert!((radius(&m[0]) - 926.0).abs() < 0.01, "{}", radius(&m[0]));
    assert!((radius(&m[1]) - 30.0).abs() < 0.01, "{}", radius(&m[1]));
    assert!((f64::from(m[1].vel_cov_m2s2[0]) - table).abs() < 1e-4);
}

// REQ: OA-TRK-019
#[test]
fn a_tis_b_a_stale_or_a_misplaced_rebroadcast_report_leaves_no_accuracy_and_quality_mode_none_of_adsr(
) {
    // Derivation: each first report states NACv 2 and may not vouch for the aircraft: TIS-B is a
    // ground system's own estimate, a stale row is old, and a latitude over 90 degrees is no
    // position (that row is removed). The report 10 s later states nothing: 100. A NACv of 0 is a
    // statement too: it takes the place of the 2 before it, and the next report has no known accuracy.
    // Quality mode removes the ADS-R report by its source and keeps nothing of it, so the direct
    // report after it has no quality in the carry age and is removed as well.
    let plain: &dyn Fn(&mut Row) = &|_| {};
    let stale: &dyn Fn(&mut Row) = &|r| r.flags |= F_STALE;
    let misplaced: &dyn Fn(&mut Row) = &|r| r.lat_e7 = 900_000_001;
    for (name, source, edit) in [
        ("TIS-B", TISB, plain),
        ("stale", ADSR, stale),
        ("misplaced", ADSR, misplaced),
    ] {
        let said = [(0, source, 2, edit), (10, ADSR, NONE_U8, plain)];
        let got = variances(&LIVE_ADSB_CONFIG, &said);
        let last = got.last().unwrap();
        assert!(
            last.0 == 10 && (last.1 - 100.0).abs() < 1e-3,
            "{name}: {last:?}"
        );
    }
    let said = [
        (0, ADSR, 2, plain),
        (5, ADSR, 0, plain),
        (10, ADSR, NONE_U8, plain),
    ];
    let got = variances(&LIVE_ADSB_CONFIG, &said);
    assert!((got[2].1 - 100.0).abs() < 1e-3, "{}", got[2].1);

    let mut repeated = row(0, 0x400032, 41.9, -88.3);
    repeated.source = ADSR;
    let mut direct = row(5, 0x400032, 41.9, -88.3);
    (direct.nac_p, direct.nic, direct.sil, direct.version) = (NONE_U8, NONE_U8, NONE_U8, NONE_U8);
    let (kept, s) = adsb_measurements(&reports(&[repeated, direct]), &AdsbConfig::default());
    assert_eq!(kept.len(), 0);
    assert_eq!(s.removed[oa_truth::REM_SOURCE], 1);
    assert_eq!(s.removed[oa_truth::REM_NO_QUALITY], 1);
}

// REQ: OA-TRK-020
#[test]
fn the_truth_gate_still_removes_below_bar_rows_as_before() {
    // Derivation: truth building is oa-truth's and does not read the live mode. The seven
    // below-bar rows are each one removal there: NACp (7), NIC (6), SIL (2), version (1), no
    // quality (unknown), source (MLAT) and source (TIS-B): removed[REM_NACP] = 1, [REM_NIC] = 1,
    // [REM_SIL] = 1, [REM_VERSION] = 1, [REM_NO_QUALITY] = 1, [REM_SOURCE] = 2.
    let rows: Vec<Row> = below_bar_rows().into_iter().map(|(_, r, _)| r).collect();
    let (_, truth_stats) = build_truth(
        &reports(&rows),
        &oa_truth::TruthConfig {
            loo: false,
            ..DEFAULT_CONFIG
        },
    )
    .unwrap();
    assert_eq!(truth_stats.removed[oa_truth::REM_NACP], 1);
    assert_eq!(truth_stats.removed[oa_truth::REM_NIC], 1);
    assert_eq!(truth_stats.removed[oa_truth::REM_SIL], 1);
    assert_eq!(truth_stats.removed[oa_truth::REM_VERSION], 1);
    assert_eq!(truth_stats.removed[oa_truth::REM_NO_QUALITY], 1);
    assert_eq!(truth_stats.removed[oa_truth::REM_SOURCE], 2);
}

/// Live-mode rows at consecutive addresses from `0x500001`, each edited by `edit`; the returned
/// measurements are keyed by address.
fn live_run(
    edits: &[&dyn Fn(&mut Row)],
    cfg: &AdsbConfig,
) -> (Vec<oa_track::Measurement>, oa_track::adsb::AdsbStats) {
    let rows: Vec<Row> = edits
        .iter()
        .enumerate()
        .map(|(i, edit)| {
            let mut r = row(0, 0x500001 + i as u32, 41.9, -88.3);
            edit(&mut r);
            r
        })
        .collect();
    adsb_measurements(&reports(&rows), cfg)
}

// REQ: OA-TRK-020
#[test]
fn live_mode_the_bar_limits_are_exact_for_nacp_and_nic() {
    // Derivation: the bar is NACp 8 to 11 (inclusive), NIC at least 7. Row 0 has NACp 8 (the
    // minimum): passes. Row 1 NACp 7: fails. Row 2 NACp 11 (the maximum printed class): passes.
    // Row 3 NACp 12 and row 4 NACp 13 (not a class): fail. Row 5 NIC 7 (the minimum): passes.
    // Row 6 NIC 6: fails. Failing rows are 1, 3, 4, 6: four low-quality reports.
    let (m, s) = live_run(
        &[
            &|r| r.nac_p = 8,
            &|r| r.nac_p = 7,
            &|r| r.nac_p = 11,
            &|r| r.nac_p = 12,
            &|r| r.nac_p = 13,
            &|r| r.nic = 7,
            &|r| r.nic = 6,
        ],
        &LIVE_ADSB_CONFIG,
    );
    assert_eq!((s.passed, s.low_quality), (7, 4));
    let low: Vec<bool> = m.iter().map(|x| x.flags & M_LOW_QUALITY != 0).collect();
    assert_eq!(low, [false, true, false, true, true, false, true]);
}

// REQ: OA-TRK-020
#[test]
fn live_mode_admits_a_position_only_when_latitude_and_longitude_are_both_valid() {
    // Derivation: valid is latitude within +-90 degrees (+-900 000 000 in 1e-7 degrees) and
    // longitude within +-180 degrees (+-1 800 000 000). Rows 0 to 3 sit on the four limits and
    // are admitted. Rows 4 to 7 are one step over a limit on one axis only (the other valid),
    // and are each removed as an invalid position: 4 removed, 4 admitted.
    let (m, s) = live_run(
        &[
            &|r| r.lat_e7 = 900_000_000,
            &|r| r.lat_e7 = -900_000_000,
            &|r| r.lon_e7 = 1_800_000_000,
            &|r| r.lon_e7 = -1_800_000_000,
            &|r| r.lat_e7 = 900_000_001,
            &|r| r.lat_e7 = -900_000_001,
            &|r| r.lon_e7 = 1_800_000_001,
            &|r| r.lon_e7 = -1_800_000_001,
        ],
        &LIVE_ADSB_CONFIG,
    );
    assert_eq!(s.passed, 4);
    assert_eq!(s.removed[oa_truth::REM_INVALID], 4);
    assert_eq!(
        m.iter().map(|x| x.addr).collect::<Vec<_>>(),
        [0x500001, 0x500002, 0x500003, 0x500004]
    );
}

// REQ: OA-TRK-019
#[test]
fn live_mode_counts_unknown_accuracy_and_scales_sigma_by_the_configured_factor() {
    // Derivation: a report without NACp (row 0), one from MLAT (row 1) and one of NACp 12
    // (row 2, not a class) take the unknown-accuracy radius, so position_accuracy_unknown is 3
    // (a product or a difference of the counter would not be). Row 3 has NACp 9 (30 m) and is
    // known. With pos_sigma_scale 2 the per-axis sigma is 2 * radius / 2.4477, so the variance
    // is (2 * 30 / S95)^2 for row 3 and (2 * 926 / S95)^2 for row 0.
    let cfg = AdsbConfig {
        pos_sigma_scale: 2.0,
        ..LIVE_ADSB_CONFIG
    };
    let (m, s) = live_run(
        &[
            &|r| r.nac_p = NONE_U8,
            &|r| r.source = 5,
            &|r| r.nac_p = 12,
            &|r| r.nac_p = 9,
        ],
        &cfg,
    );
    assert_eq!((s.passed, s.position_accuracy_unknown), (4, 3));
    let var = |epu: f64| (2.0 * epu / S95).powi(2);
    assert!((f64::from(m[3].pos_cov_m2[0]) - var(30.0)).abs() < 1e-2 * var(30.0));
    for x in &m[..3] {
        assert!((f64::from(x.pos_cov_m2[0]) - var(926.0)).abs() < 1e-2 * var(926.0));
    }
}

// REQ: OA-TRK-019
#[test]
fn an_unusable_sigma_refuses_the_report_and_counts_it_as_a_nacp_removal() {
    // Derivation: with an infinite position-sigma scale every sigma is infinite, so every report
    // is refused and counted under the NACp reason, one each: 2 reports give 2 (a count that
    // is multiplied or reduced instead of increased gives 0 or fails). Quality mode and live
    // mode share the refusal.
    for cfg in [AdsbConfig::default(), LIVE_ADSB_CONFIG] {
        let cfg = AdsbConfig {
            pos_sigma_scale: f64::INFINITY,
            ..cfg
        };
        let (m, s) = live_run(&[&|_| {}, &|_| {}], &cfg);
        assert!(m.is_empty());
        assert_eq!(s.passed, 0);
        assert_eq!(s.removed[oa_truth::REM_NACP], 2);
    }
}

// REQ: OA-TRK-025
#[test]
fn the_scoring_confirmation_window_is_init_n_times_the_init_interval_with_a_one_second_floor() {
    // Derivation: window = init_n * max(p90, 1 s). DEFAULT_CONFIG init_n is 3: p90 of 40 s gives
    // 120 s; p90 of 0 is floored to 1 s, giving 3 s. The base's own window is not carried over.
    let iv = |p90_ns| IntervalStats {
        n: 1,
        p50_ns: 10_000_000_000,
        p90_ns,
        p99_ns: p90_ns,
    };
    let base = oa_track::TrackerConfig {
        init_confirm_window_ns: 7,
        init_n: 4,
        ..oa_track::DEFAULT_CONFIG
    };
    assert_eq!(
        scoring_config(&base, &iv(40_000_000_000)).init_confirm_window_ns,
        160_000_000_000
    );
    assert_eq!(
        scoring_config(&base, &iv(0)).init_confirm_window_ns,
        4_000_000_000
    );
    assert_eq!(
        scoring_config(&base, &iv(1_000_000_001)).init_confirm_window_ns,
        4_000_000_004
    );
}

/// Six stationary live-mode reports of one aircraft, one second apart, each carrying `squawk`,
/// through the adapter and into a tracker. Returns the measurements, the stats, and the tracker.
fn squawk_run(
    squawk: u16,
) -> (
    Vec<oa_track::Measurement>,
    oa_track::adsb::AdsbStats,
    oa_track::Tracker,
    oa_track::TrackOutput,
) {
    let rows: Vec<Row> = (0..6)
        .map(|k| Row {
            squawk,
            gs_dkt: 0,
            track_ddeg: 0,
            ..row(k, 0x500001, 41.9, -88.3)
        })
        .collect();
    let (ms, stats) = adsb_measurements(&reports(&rows), &LIVE_ADSB_CONFIG);
    let cfg = oa_track::TrackerConfig {
        max_tracks: 8,
        out_capacity: 1 << 12,
        log_capacity: 64,
        ..oa_track::DEFAULT_CONFIG
    };
    let mut t = oa_track::tracker_new(&cfg).unwrap();
    let mut out = oa_track::output_new(cfg.out_capacity);
    for m in &ms {
        oa_track::tracker_update(&mut t, m, &mut out);
    }
    (ms, stats, t, out)
}

// REQ: OA-ADSB-176
#[test]
fn an_emergency_squawk_reaches_the_tracker_as_its_octal_code_and_the_track_exists() {
    // Derivation: the row value 7700 is the code 0o7700 (4032), under the 0o7777 limit the tracker
    // enforces, so no report is refused; 7500 and 7600 likewise. Six reports confirm the track.
    for (raw, code) in [
        (7700u16, 0o7700u16),
        (7500, 0o7500),
        (7600, 0o7600),
        (7777, 0o7777),
    ] {
        let (ms, stats, t, out) = squawk_run(raw);
        assert_eq!(ms.len(), 6, "{raw}");
        assert!(ms.iter().all(|m| m.ident == code), "{raw}");
        assert_eq!(stats.squawk_invalid, 0);
        assert_eq!(oa_track::tracker_stats(&t).refused, [0; 7], "{raw}");
        let live = oa_track::tracker_live(&t);
        assert_eq!(live.iter().filter(|(a, _)| *a == 0x500001).count(), 1);
        assert!(oa_track::tracker_live(&t)
            .iter()
            .any(|(a, _)| *a == 0x500001));
        // The newest output row carries the code, with the time of the last report (5 s).
        assert_eq!(out.ident.last(), Some(&code));
        assert_eq!(out.ident_ns.last(), Some(&5_000_000_000));
        assert_eq!(out.ident_conflict.last(), Some(&0));
    }
}

// REQ: OA-ADSB-176
#[test]
fn an_invalid_squawk_is_no_code_and_counted_and_the_measurement_is_kept() {
    // Derivation: 7778 is one above 7777, 7708 has a digit 8, 9999 has digit 9: each is invalid, so
    // the ident is NO_IDENT and one count per report (6), while every measurement is kept and the
    // track is confirmed with no code. The absent marker is no code and no count.
    for raw in [7778u16, 7708, 9999, 10_000] {
        let (ms, stats, t, out) = squawk_run(raw);
        assert_eq!(ms.len(), 6, "{raw}");
        assert!(ms.iter().all(|m| m.ident == oa_track::NO_IDENT), "{raw}");
        assert_eq!(stats.squawk_invalid, 6, "{raw}");
        assert_eq!(stats.passed, 6);
        assert_eq!(oa_track::tracker_stats(&t).refused, [0; 7]);
        assert!(oa_track::tracker_live(&t)
            .iter()
            .any(|(a, _)| *a == 0x500001));
        assert!(!out.ident.is_empty());
        assert!(out.ident.iter().all(|&i| i == oa_track::NO_IDENT));
    }
    let (ms, stats, _, _) = squawk_run(NONE_U16);
    assert_eq!(ms.len(), 6);
    assert!(ms.iter().all(|m| m.ident == oa_track::NO_IDENT));
    assert_eq!(stats.squawk_invalid, 0);
}

// REQ: OA-TRK-018
#[test]
fn the_default_configuration_is_the_design_one_and_an_unusable_default_nacv_is_refused() {
    let design = oa_track::adsb::DEFAULT_ADSB_CONFIG;
    assert_eq!(AdsbConfig::default().default_nacv, design.default_nacv);
    assert_eq!(check_adsb_config(&design), Ok(()));
    for nacv in [0, 5] {
        let cfg = AdsbConfig {
            default_nacv: nacv,
            ..AdsbConfig::default()
        };
        assert_eq!(check_adsb_config(&cfg), Err("default_nacv"));
    }
}

// REQ: OA-TRK-018
#[test]
fn a_row_the_columns_do_not_reach_and_an_accuracy_with_no_bound_are_counted_as_removed() {
    let mut r = reports(&[row(1, 0x100001, 41.9, -88.3)]);
    r.time_ns.push(2_000_000_000);
    let (m, s) = adsb_measurements(&r, &AdsbConfig::default());
    assert_eq!((m.len(), s.removed[oa_truth::REM_INVALID]), (1, 1));
    // NACp 12 passes the gate but has no bound in the table, so the report is refused.
    let mut unbounded = row(1, 0x100002, 41.9, -88.3);
    unbounded.nac_p = 12;
    let (m, s) = adsb_measurements(&reports(&[unbounded]), &AdsbConfig::default());
    assert!(m.is_empty());
    assert_eq!(s.removed[oa_truth::REM_NACP], 1);
}

// REQ: OA-TRK-018
#[test]
fn a_gate_that_lets_nacp_zero_through_leaves_a_report_with_no_bound_counted_as_removed() {
    // The adapter takes the gates as given: with a minimum NACp of 0, a report of NACp 0 passes the
    // quality rules, has no bound in the table, and is refused and counted; NACp 1, the first with a
    // bound (18,520 m), is kept with that bound's variance.
    let cfg = AdsbConfig {
        gates: oa_truth::TruthConfig {
            min_nacp: 0,
            ..DEFAULT_CONFIG
        },
        ..AdsbConfig::default()
    };
    let mut none = row(1, 0x100001, 41.9, -88.3);
    none.nac_p = 0;
    let (m, s) = adsb_measurements(&reports(&[none]), &cfg);
    assert!(m.is_empty());
    assert_eq!((s.passed, s.removed[oa_truth::REM_NACP]), (0, 1));
    assert_eq!(s.removed.iter().sum::<u64>(), 1);
    let mut first = row(1, 0x100002, 41.9, -88.3);
    first.nac_p = 1;
    let (m, s) = adsb_measurements(&reports(&[first]), &cfg);
    assert_eq!(
        (m.len(), s.passed, s.removed.iter().sum::<u64>()),
        (1, 1, 0)
    );
    let sigma = 18_520.0 / S95;
    assert!((f64::from(m[0].pos_cov_m2[0]) - sigma * sigma).abs() < sigma * sigma * 1e-6);
    // Under the design's gate (a minimum of 1) the same report never reaches the bound.
    let (m, s) = adsb_measurements(&reports(&[none]), &AdsbConfig::default());
    assert!(m.is_empty());
    assert_eq!((s.removed[oa_truth::REM_NACP], s.passed), (1, 0));
}
