//! The residual of one report against one plot: hand-worked geometry, the carry by velocity, the
//! bound arithmetic and every comparison at its exact limit.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use core::f64::consts::{FRAC_PI_2, PI, TAU};
use oa_adsb_check::*;

fn run(r: &Report, p: &Plot, c: &Config) -> Residual {
    residual(r, p, c).unwrap()
}

// REQ: OA-TRK-425
#[test]
fn due_north_of_the_site() {
    let r = run(&report_north(), &plot_north(), &config());
    assert_near(r.predicted_range_m, NORTH_RANGE, RANGE_TOL);
    assert_near(r.predicted_azimuth_rad, 0.0, AZ_TOL);
    assert_near(r.range_diff_m, 0.0, RANGE_TOL);
    assert_near(r.azimuth_diff_rad, 0.0, AZ_TOL);
    assert!(r.range_inside && r.azimuth_inside && r.inside());
}

// REQ: OA-TRK-425
#[test]
fn due_east_of_the_site_at_sea_level() {
    // On the equator the chord to a point 1 deg of longitude east is 2 a sin(0.5 deg).
    let a = 6_378_137.0_f64;
    let chord = 2.0 * a * 0.5_f64.to_radians().sin();
    assert_near(chord, EAST_RANGE, 1e-8);
    let mut rep = report_north();
    rep.latitude_deg = 0.0;
    rep.longitude_deg = 1.0;
    rep.altitude_ft = Some(0.0);
    let mut plot = plot_north();
    plot.range_m = EAST_RANGE;
    plot.azimuth_rad = FRAC_PI_2;
    let r = run(&rep, &plot, &config());
    assert_near(r.predicted_range_m, chord, RANGE_TOL);
    assert_near(r.predicted_azimuth_rad, FRAC_PI_2, AZ_TOL);
    assert_near(r.range_diff_m, 0.0, RANGE_TOL);
    assert_near(r.azimuth_diff_rad, 0.0, AZ_TOL);
    assert!(r.inside());
}

// REQ: OA-TRK-425
#[test]
fn a_site_away_from_the_origin_with_height() {
    let rep = Report {
        latitude_deg: 45.5,
        longitude_deg: -99.0,
        altitude_ft: Some(20_000.0),
        ..report_north()
    };
    let plot = Plot {
        site_latitude_deg: 45.0,
        site_longitude_deg: -100.0,
        site_height_m: 250.0,
        range_m: OFFSET_RANGE,
        azimuth_rad: OFFSET_AZIMUTH,
        ..plot_north()
    };
    let r = run(&rep, &plot, &config());
    assert_near(r.predicted_range_m, OFFSET_RANGE, RANGE_TOL);
    assert_near(r.predicted_azimuth_rad, OFFSET_AZIMUTH, AZ_TOL);
    // The site's height matters: 250 m of it moves the range by hundreds of metres here.
    let low = Plot {
        site_height_m: 0.0,
        ..plot
    };
    let r0 = run(&rep, &low, &config());
    assert!((r0.predicted_range_m - r.predicted_range_m).abs() > 10.0);
}

// REQ: OA-TRK-425
#[test]
fn the_report_altitude_wins_over_the_plot_height_and_the_plot_height_fills_in() {
    let mut plot = plot_north();
    plot.height_ft = Some(30_000.0);
    let r = run(&report_north(), &plot, &config());
    assert_near(r.predicted_range_m, NORTH_RANGE, RANGE_TOL);
    let mut rep = report_north();
    rep.altitude_ft = None;
    plot.height_ft = Some(10_000.0);
    let r = run(&rep, &plot, &config());
    assert_near(r.predicted_range_m, NORTH_RANGE, RANGE_TOL);
    plot.height_ft = Some(30_000.0);
    let r = run(&rep, &plot, &config());
    // 30 000 ft instead of 10 000 ft puts the target 388 m farther.
    assert_near(r.predicted_range_m, 111029.92480912466, RANGE_TOL);
}

// REQ: OA-TRK-425
#[test]
fn azimuth_across_the_zero_wrap_takes_the_short_way() {
    // Predicted just east of north (0.010066 rad); the plot is just west of north.
    let rep = Report {
        longitude_deg: 0.01,
        ..report_north()
    };
    let mut plot = plot_north();
    plot.range_m = NE_RANGE;
    plot.azimuth_rad = TAU - 0.002;
    let r = run(&rep, &plot, &config());
    assert_near(r.predicted_azimuth_rad, NE_AZIMUTH, AZ_TOL);
    assert_near(r.azimuth_diff_rad, -(0.002 + NE_AZIMUTH), 1e-10);
    // Predicted just west of north (2 pi - 0.010066); the plot is just east of north.
    let rep = Report {
        longitude_deg: -0.01,
        ..report_north()
    };
    plot.azimuth_rad = 0.002;
    let r = run(&rep, &plot, &config());
    assert_near(r.predicted_azimuth_rad, NW_AZIMUTH, AZ_TOL);
    assert_near(r.azimuth_diff_rad, 0.002 + (TAU - NW_AZIMUTH), 1e-10);
}

// REQ: OA-TRK-425
#[test]
fn one_nautical_mile_off_in_range_only() {
    for sign in [1.0, -1.0] {
        let mut plot = plot_north();
        plot.range_m = NORTH_RANGE + sign * 1852.0;
        let r = run(&report_north(), &plot, &config());
        assert_near(r.range_diff_m, sign * 1852.0, RANGE_TOL);
        assert_near(r.azimuth_diff_rad, 0.0, AZ_TOL);
        assert!(!r.range_inside);
        assert!(r.azimuth_inside);
        assert!(!r.inside());
    }
}

// REQ: OA-TRK-425
#[test]
fn one_nautical_mile_off_in_azimuth_only() {
    let delta = 1852.0 / NORTH_GROUND;
    let mut plot = plot_north();
    plot.azimuth_rad = delta;
    let r = run(&report_north(), &plot, &config());
    assert_near(r.azimuth_diff_rad, delta, AZ_TOL);
    assert_near(r.range_diff_m, 0.0, RANGE_TOL);
    assert!(r.range_inside);
    assert!(!r.azimuth_inside);
    assert!(!r.inside());
    // The other way, across the wrap: the same angle west of north.
    plot.azimuth_rad = TAU - delta;
    let r = run(&report_north(), &plot, &config());
    assert_near(r.azimuth_diff_rad, -delta, 1e-10);
    assert!(!r.azimuth_inside);
    assert!(r.range_inside);
}

fn moving(east_mps: f64, north_mps: f64) -> Report {
    Report {
        velocity: Some(Velocity {
            east_mps,
            north_mps,
        }),
        ..report_north()
    }
}

// REQ: OA-TRK-425
#[test]
fn velocity_carries_the_position_over_five_seconds() {
    let mut plot = plot_north();
    plot.time_ns = T0 + 5 * SEC;
    plot.range_m = CARRY_EAST_RANGE;
    plot.azimuth_rad = CARRY_EAST_AZIMUTH;
    let r = run(&moving(100.0, 0.0), &plot, &config());
    assert_near(r.predicted_range_m, CARRY_EAST_RANGE, RANGE_TOL);
    assert_near(r.predicted_azimuth_rad, CARRY_EAST_AZIMUTH, AZ_TOL);
    // 500 m east of a point 110.6 km north: atan(500 / ground range), to the curvature of the axes.
    assert_near(r.predicted_azimuth_rad, (500.0 / NORTH_GROUND).atan(), 1e-8);
    assert_near(r.range_diff_m, 0.0, RANGE_TOL);
    // The same 500 m from 50 m/s over 10 s (the age limit exactly).
    plot.time_ns = T0 + 10 * SEC;
    let r = run(&moving(50.0, 0.0), &plot, &config());
    assert_near(r.predicted_azimuth_rad, CARRY_EAST_AZIMUTH, AZ_TOL);
    // No carry at all when the velocity is zero: the position stays.
    let r = run(&moving(0.0, 0.0), &plot, &config());
    assert_near(r.predicted_azimuth_rad, 0.0, AZ_TOL);
    assert_near(r.predicted_range_m, NORTH_RANGE, RANGE_TOL);
}

// REQ: OA-TRK-425
#[test]
fn a_plot_before_the_report_carries_backwards() {
    let mut plot = plot_north();
    plot.time_ns = T0 - 5 * SEC;
    let r = run(&moving(100.0, 0.0), &plot, &config());
    assert_near(r.predicted_azimuth_rad, CARRY_WEST_AZIMUTH, AZ_TOL);
    assert_near(r.predicted_range_m, CARRY_EAST_RANGE, RANGE_TOL);
}

// REQ: OA-TRK-425
#[test]
fn the_north_component_of_velocity_moves_the_position_north() {
    let mut plot = plot_north();
    plot.time_ns = T0 + 5 * SEC;
    let r = run(&moving(0.0, 60.0), &plot, &config());
    assert_near(r.predicted_range_m, CARRY_NORTH_RANGE, RANGE_TOL);
    assert_near(r.predicted_azimuth_rad, 0.0, AZ_TOL);
    // East and north together: the east shift and the north shift of the two cases above.
    let both = run(&moving(100.0, 60.0), &plot, &config());
    assert!(both.predicted_range_m > CARRY_NORTH_RANGE);
    assert_near(
        both.predicted_azimuth_rad,
        (500.0 / (NORTH_GROUND + 300.0)).atan(),
        1e-7,
    );
}

// REQ: OA-TRK-425
#[test]
fn a_target_over_the_site_has_an_azimuth_bound_of_about_pi_per_gate() {
    let rep = Report {
        latitude_deg: 0.0,
        longitude_deg: 0.0,
        ..report_north()
    };
    let mut plot = plot_north();
    plot.range_m = 3048.0;
    plot.azimuth_rad = 2.0;
    let r = run(&rep, &plot, &config());
    assert_near(r.predicted_range_m, 3048.0, RANGE_TOL);
    let expected = 3.0 * 0.001_f64.hypot(PI) + 0.0005;
    assert_near(r.azimuth_bound_rad, expected, 1e-9);
    assert!(r.azimuth_bound_rad > PI);
    // Any azimuth is inside the bound.
    assert!(r.azimuth_inside);
}

// REQ: OA-TRK-425
#[test]
fn the_bound_is_gate_times_the_root_sum_square_plus_the_bias() {
    // sigma 3 and a position sigma of exactly 4 give 5; gate 2 gives 10; the bias adds 0.5.
    let rep = Report {
        radius_95_m: Some(4.0 * RADIUS_95_PER_SIGMA),
        ..report_north()
    };
    let mut plot = plot_north();
    plot.range_sigma_m = 3.0;
    plot.range_bias_bound_m = 0.5;
    let mut cfg = config();
    cfg.gate_sigmas = 2.0;
    let r = run(&rep, &plot, &cfg);
    assert_eq!(r.position_sigma_m, 4.0);
    assert_eq!(r.range_bound_m, 10.5);
    // The azimuth term: the position sigma over the ground range, in quadrature with the sigma.
    plot.azimuth_sigma_rad = 4.0e-5;
    plot.azimuth_bias_bound_rad = 1.0e-5;
    let r = run(&rep, &plot, &cfg);
    let t = 4.0 / NORTH_GROUND;
    let expected = 2.0 * (4.0e-5_f64 * 4.0e-5 + t * t).sqrt() + 1.0e-5;
    assert!((r.azimuth_bound_rad - expected).abs() <= 1e-9 * expected);
    // Gate 1 and no bias.
    cfg.gate_sigmas = 1.0;
    plot.range_bias_bound_m = 0.0;
    plot.azimuth_bias_bound_rad = 0.0;
    let r = run(&rep, &plot, &cfg);
    assert_eq!(r.range_bound_m, 5.0);
    let expected = (4.0e-5_f64 * 4.0e-5 + t * t).sqrt();
    assert!((r.azimuth_bound_rad - expected).abs() <= 1e-9 * expected);
}

// REQ: OA-TRK-425
#[test]
fn the_ninety_five_percent_radius_converts_to_one_sigma() {
    assert_eq!(position_sigma_m(RADIUS_95_PER_SIGMA), 1.0);
    assert_eq!(position_sigma_m(2.0 * RADIUS_95_PER_SIGMA), 2.0);
    assert_near(
        position_sigma_m(100.0),
        100.0 / 2.447_746_830_680_816,
        1e-12,
    );
    // 95% of a circular Gaussian lies within K sigma: 1 - exp(-K^2 / 2) = 0.95.
    let mass = 1.0 - (-RADIUS_95_PER_SIGMA * RADIUS_95_PER_SIGMA / 2.0).exp();
    assert_near(mass, 0.95, 1e-12);
    // And the table value is what the residual reports.
    let r = run(&report_north(), &plot_north(), &config());
    assert_eq!(r.position_sigma_m, position_sigma_m(100.0));
}

/// The first result for `rep` and `plot`, to read the predicted values from.
fn first(rep: &Report, plot: &Plot) -> Residual {
    run(rep, plot, &config())
}

// REQ: OA-TRK-425
#[test]
fn the_range_comparison_at_its_exact_limit_and_one_float_either_side() {
    // Position sigma 4, range sigma 3: the root sum square is 5, the gate is 1, so the bound is
    // 5 + bias. For a difference d in [5, 10] the bias d - 5 is exact (Sterbenz) and so is 5 + bias.
    let rep = Report {
        radius_95_m: Some(4.0 * RADIUS_95_PER_SIGMA),
        ..report_north()
    };
    let mut cfg = config();
    cfg.gate_sigmas = 1.0;
    for sign in [1.0, -1.0] {
        let mut plot = plot_north();
        plot.range_sigma_m = 3.0;
        plot.range_bias_bound_m = 0.0;
        let predicted = first(&rep, &plot).predicted_range_m;
        plot.range_m = predicted + sign * 7.0;
        let d = first(&rep, &plot).range_diff_m.abs();
        assert!((6.99..7.01).contains(&d));
        for (target, inside) in [(d, true), (d.next_up(), true), (d.next_down(), false)] {
            plot.range_bias_bound_m = target - 5.0;
            let r = run(&rep, &plot, &cfg);
            assert_eq!(r.range_bound_m, target);
            assert_eq!(r.range_diff_m.abs(), d);
            assert_eq!(r.range_inside, inside, "bound {target} for difference {d}");
        }
    }
}

// REQ: OA-TRK-425
#[test]
fn the_azimuth_comparison_at_its_exact_limit_and_one_float_either_side() {
    // A 1e-6 m radius makes the position term vanish, so the bound is the sigma plus the bias.
    let rep = Report {
        longitude_deg: 0.01,
        radius_95_m: Some(1.0e-6),
        ..report_north()
    };
    let sigma = 0.004;
    let mut cfg = config();
    cfg.gate_sigmas = 1.0;
    for sign in [1.0, -1.0] {
        let mut plot = plot_north();
        plot.range_m = NE_RANGE;
        plot.azimuth_sigma_rad = sigma;
        plot.azimuth_bias_bound_rad = 0.0;
        let predicted = first(&rep, &plot).predicted_azimuth_rad;
        plot.azimuth_rad = predicted + sign * 0.006;
        let r = run(&rep, &plot, &cfg);
        assert_eq!(r.azimuth_bound_rad, sigma);
        let d = r.azimuth_diff_rad.abs();
        assert!((0.0059..0.0061).contains(&d));
        for (target, inside) in [(d, true), (d.next_up(), true), (d.next_down(), false)] {
            plot.azimuth_bias_bound_rad = target - sigma;
            let r = run(&rep, &plot, &cfg);
            assert_eq!(r.azimuth_bound_rad, target);
            assert_eq!(r.azimuth_diff_rad.abs(), d);
            assert_eq!(
                r.azimuth_inside, inside,
                "bound {target} for difference {d}"
            );
        }
    }
}

// REQ: OA-TRK-425
#[test]
fn the_two_comparisons_are_independent() {
    let delta = 1852.0 / NORTH_GROUND;
    let mut plot = plot_north();
    plot.range_m = NORTH_RANGE + 1852.0;
    plot.azimuth_rad = delta;
    let r = run(&report_north(), &plot, &config());
    assert!(!r.range_inside && !r.azimuth_inside && !r.inside());
    plot.azimuth_rad = 0.0;
    let r = run(&report_north(), &plot, &config());
    assert!(!r.range_inside && r.azimuth_inside && !r.inside());
}
