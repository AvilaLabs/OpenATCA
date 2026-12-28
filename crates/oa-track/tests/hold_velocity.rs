//! Made-up cases round a ground hold: a velocity the tracker must not lose or claim, after ground
//! reports from an aircraft that flies on and after a gap, and a move left open when the hold begins.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_geo::aeqd::project;
use oa_track::{
    output_new, r95_m_of, tracker_advance, tracker_hold_on_ground, tracker_new, tracker_predict,
    tracker_stats, tracker_update, TrackOutput, Tracker, M_RADAR_PLOT, O_MOVE_UNCONFIRMED,
    O_VELOCITY_UNKNOWN,
};

const ADDR: u32 = 0xABC123;

/// A row's place, metres east and north in the truth frame.
fn place(row: &oa_track::OutRow) -> (f64, f64) {
    let (lat, lon) = (f64::from(row.lat_e7) / 1.0e7, f64::from(row.lon_e7) / 1.0e7);
    project(&frame0(), lat, lon)
}

struct Flight {
    t: Tracker,
    out: TrackOutput,
    rng: Rng,
}

impl Flight {
    fn new() -> Flight {
        let cfg = big_config();
        Flight {
            t: tracker_new(&cfg).unwrap(),
            out: output_new(cfg.out_capacity),
            rng: Rng(7),
        }
    }

    /// One report at second `at` of `man`, with its velocity when `sigma_vel` says so. Returns
    /// the published speed (m/s), heading (degrees) and whether they are called known.
    fn report(&mut self, man: &Manoeuvre, at: u32, sigma_vel: Option<f64>) -> (f64, f64, bool) {
        let truth = man.at_lagged_velocity(f64::from(at), 0.0, 0.0);
        let m = measure(
            &frame0(),
            ADDR,
            f64::from(at),
            &truth,
            SIGMA_POS,
            sigma_vel,
            false,
            &mut self.rng,
        );
        tracker_update(&mut self.t, &with_lag(m), &mut self.out);
        self.row(at)
    }

    fn row(&mut self, at: u32) -> (f64, f64, bool) {
        tracker_advance(&mut self.t, i64::from(at) * 1_000_000_000, &mut self.out);
        let Some(i) = self.out.t_ns.len().checked_sub(1) else {
            return (0.0, 0.0, false);
        };
        let (ve, vn) = (
            f64::from(self.out.vel_east_mps[i]),
            f64::from(self.out.vel_north_mps[i]),
        );
        (
            ve.hypot(vn),
            ve.atan2(vn).to_degrees().rem_euclid(360.0),
            self.out.flags[i] & O_VELOCITY_UNKNOWN == 0,
        )
    }

    /// A radar plot, a position alone, at second `at` of `man`.
    fn plot(&mut self, man: &Manoeuvre, at: u32) -> (f64, f64, bool) {
        let truth = man.at(f64::from(at), 0.0, 0.0);
        let mut m = measure(
            &frame0(),
            ADDR,
            f64::from(at),
            &truth,
            SIGMA_POS,
            None,
            false,
            &mut self.rng,
        );
        m.flags |= M_RADAR_PLOT;
        tracker_update(&mut self.t, &m, &mut self.out);
        self.row(at)
    }

    fn hold(&mut self, at: u32) {
        assert!(tracker_hold_on_ground(
            &mut self.t,
            ADDR,
            i64::from(at) * 1_000_000_000
        ));
        self.row(at);
    }
}

// REQ: OA-TRK-454
#[test]
fn a_track_takes_up_its_reported_speed_with_the_first_report_after_ground_reports() {
    for speed in [30.0, 60.0, 100.0] {
        for sigma in [0.5, 1.0, SIGMA_VEL] {
            let man = Manoeuvre::straight(speed, 90.0);
            let mut f = Flight::new();
            for at in 0..=20 {
                f.report(&man, at, Some(sigma));
            }
            (21..=30).for_each(|at| f.hold(at));
            for at in 31..=45 {
                let (shown, heading, known) = f.report(&man, at, Some(sigma));
                // The report that ends the hold may be refused when the aircraft went far from
                // where it was held; its speed is then not called known.
                if at == 31 && !known {
                    continue;
                }
                assert!(
                    known && (shown - speed).abs() < 5.0 && (heading - 90.0).abs() < 5.0,
                    "{speed} m/s, sigma {sigma}, at {at}: {shown:.1} {heading:.0} {known}"
                );
            }
            assert!(tracker_stats(&f.t).jump_rejected <= 1);
            assert_eq!(tracker_stats(&f.t).resyncs, 0);
        }
    }
}

// REQ: OA-TRK-453, OA-TRK-454
#[test]
fn the_speed_from_before_a_hold_does_not_make_the_speed_after_it_known() {
    // A hold too short for the gap rule to end the run, ended by a report with no velocity.
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::new();
    for at in 0..=20 {
        f.report(&man, at, Some(SIGMA_VEL));
    }
    f.hold(21);
    let (_, _, known) = f.report(&man, 22, None);
    assert!(!known);
    let (shown, _, known) = f.report(&man, 23, Some(SIGMA_VEL));
    assert!(known && (shown - 100.0).abs() < 3.0, "{shown}");
}

// REQ: OA-TRK-453, OA-TRK-454
#[test]
fn a_radar_plot_after_a_short_hold_does_not_publish_the_held_speed_as_known() {
    // The plot ends the held state while the reports from before the hold are still recent.
    let man = Manoeuvre::straight(30.0, 90.0);
    let mut f = Flight::new();
    for at in 0..=20 {
        f.report(&man, at, Some(SIGMA_VEL));
    }
    f.hold(21);
    let (shown, _, known) = f.plot(&man, 22);
    assert_eq!(tracker_stats(&f.t).jump_rejected, 0);
    assert!(!known, "{shown}");
    let (shown, _, known) = f.report(&man, 23, Some(SIGMA_VEL));
    assert!(known && (shown - 30.0).abs() < 3.0, "{shown}");
}

// REQ: OA-TRK-453
#[test]
fn a_velocity_the_filter_did_not_use_does_not_make_the_speed_known() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::new();
    for at in 0..=20 {
        f.report(&man, at, Some(SIGMA_VEL));
    }
    // A gap past the coast rule, then a velocity the other way at the right position.
    let truth = man.at(30.0, 0.0, 0.0);
    let back = Truth {
        ve: -3.0 * truth.ve,
        ..truth
    };
    let m = measure(
        &frame0(),
        ADDR,
        30.0,
        &back,
        SIGMA_POS,
        Some(SIGMA_VEL),
        false,
        &mut f.rng,
    );
    tracker_update(&mut f.t, &m, &mut f.out);
    let (_, _, known) = f.row(30);
    assert_eq!(tracker_stats(&f.t).velocity_gated, 1);
    assert!(!known);
}

/// Twenty seconds eastbound at 100 m/s, then after a gap one report `side` m to the north at
/// second `at`: taken, and marked until a second one decides.
fn with_a_move_open(at: u32, side: f64) -> (Flight, Manoeuvre) {
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::new();
    for k in 0..=20 {
        f.report(&man, k, Some(SIGMA_VEL));
    }
    let truth = man.at(f64::from(at), 0.0, 0.0);
    let away = Truth {
        n: truth.n + side,
        ..truth
    };
    let m = measure(
        &frame0(),
        ADDR,
        f64::from(at),
        &away,
        SIGMA_POS,
        Some(SIGMA_VEL),
        false,
        &mut f.rng,
    );
    tracker_update(&mut f.t, &m, &mut f.out);
    f.row(at);
    assert_eq!(tracker_stats(&f.t).moves_unconfirmed, 1);
    (f, man)
}

// REQ: OA-TRK-348, OA-TRK-349, OA-TRK-454
#[test]
fn a_ground_report_inside_a_move_s_window_leaves_the_way_back() {
    let (mut f, man) = with_a_move_open(40, 3_000.0);
    f.hold(41);
    for at in 42..=44 {
        f.report(&man, at, Some(SIGMA_VEL));
    }
    let s = tracker_stats(&f.t);
    assert_eq!((s.moves_rolled_back, s.moves_undecided), (1, 0), "{s:?}");
    let i = f.out.t_ns.len() - 1;
    assert_eq!(f.out.flags[i] & O_MOVE_UNCONFIRMED, 0);
    assert!(r95_m_of(&f.out.pos_cov_m2[i]) < 500.0);
    let (row, _, _) = tracker_predict(&f.t, ADDR, 44_000_000_000).unwrap();
    let (_, north) = place(&row);
    assert!(north.abs() < 100.0, "{north:.0} m north of the old path");
}

// REQ: OA-TRK-348, OA-TRK-454
#[test]
fn a_ground_hold_past_a_move_s_window_ends_it_and_its_widening() {
    let (mut f, _) = with_a_move_open(30, 1_200.0);
    // Ground reports for 15 s and then none: the old path must not go on widening the row.
    for at in 31..=55 {
        if at <= 45 {
            f.hold(at);
        } else {
            f.row(at);
        }
        let i = f.out.t_ns.len() - 1;
        let radius = r95_m_of(&f.out.pos_cov_m2[i]);
        let marked = f.out.flags[i] & O_MOVE_UNCONFIRMED != 0;
        // The window is 5 s at one report a second: up to 35 s the move is as it was, its
        // radius what reaches the old path, 100 m/s going on from the held place.
        assert_eq!(marked, at <= 35, "at {at}");
        assert!(
            radius < if marked { 2_000.0 } else { 500.0 },
            "at {at}: {radius:.0} m"
        );
    }
}

// REQ: OA-TRK-349, OA-TRK-454
#[test]
fn a_late_report_after_the_hold_ending_report_keeps_the_way_back() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::new();
    for at in 0..=20 {
        f.report(&man, at, Some(SIGMA_VEL));
    }
    f.hold(21);
    // The report that ends the hold is 1.2 km to the north: taken after 9 s, and a move.
    let send = |f: &mut Flight, at: f64, north: f64| {
        let truth = man.at(at, 0.0, 0.0);
        let away = Truth {
            n: truth.n + north,
            ..truth
        };
        let m = measure(
            &frame0(),
            ADDR,
            at,
            &away,
            SIGMA_POS,
            Some(SIGMA_VEL),
            false,
            &mut f.rng,
        );
        tracker_update(&mut f.t, &m, &mut f.out);
    };
    send(&mut f, 30.0, 1_200.0);
    assert_eq!(tracker_stats(&f.t).moves_unconfirmed, 1);
    // Two reports too soon to decide the move, the later of the two arriving first.
    send(&mut f, 30.4, 1_200.0);
    send(&mut f, 30.2, 1_200.0);
    let s = tracker_stats(&f.t);
    assert_eq!((s.refiltered, s.moves_confirmed), (1, 0), "{s:?}");
    assert_eq!(s.moves_rollback_lost_late, 0, "{s:?}");
    f.row(31);
    let i = f.out.t_ns.len() - 1;
    let radius = r95_m_of(&f.out.pos_cov_m2[i]);
    assert!(radius < 5_000.0, "{radius:.0} m");
}

// REQ: OA-TRK-454
#[test]
fn the_report_that_ends_a_hold_covers_the_roll_and_then_25_m_s() {
    // Held where it was last reported; the report that ends the hold comes `gap` s after the last
    // ground report, `side` m away.
    let refused = |gap: u32, side: f64| {
        let man = Manoeuvre::straight(30.0, 90.0);
        let mut f = Flight::new();
        for at in 0..=20 {
            f.report(&man, at, Some(SIGMA_VEL));
        }
        f.hold(21);
        let at = f64::from(21 + gap);
        let truth = man.at(21.0, 0.0, 0.0);
        let away = Truth {
            n: truth.n + side,
            ..truth
        };
        let m = measure(
            &frame0(),
            ADDR,
            at,
            &away,
            SIGMA_POS,
            Some(SIGMA_VEL),
            false,
            &mut f.rng,
        );
        tracker_update(&mut f.t, &m, &mut f.out);
        tracker_stats(&f.t).jump_rejected
    };
    assert_eq!(refused(1, 500.0), 0);
    assert_eq!(refused(20, 8_000.0), 1);
}

// REQ: OA-TRK-453, OA-TRK-454
#[test]
fn ground_and_airborne_reports_in_turn_move_the_track_to_each_airborne_one() {
    let man = Manoeuvre::straight(60.0, 90.0);
    let mut f = Flight::new();
    for at in 0..=20 {
        f.report(&man, at, Some(SIGMA_VEL));
    }
    for at in 21..=30 {
        let airborne = at % 2 == 0;
        let (shown, _, known) = if airborne {
            f.report(&man, at, Some(SIGMA_VEL))
        } else {
            f.hold(at);
            f.row(at)
        };
        let (row, _, _) = tracker_predict(&f.t, ADDR, i64::from(at) * 1_000_000_000).unwrap();
        let (east, north) = place(&row);
        // The place of the newest airborne report, taken as it is.
        let seen = f64::from(at - u32::from(!airborne));
        let truth = man.at(seen.max(20.0), 0.0, 0.0);
        assert!(
            (east - truth.e).hypot(north - truth.n) < 100.0,
            "at {at}: {:.0} {north:.0}",
            east - truth.e
        );
        assert_eq!(known, airborne, "at {at}");
        assert!(
            !airborne || (shown - 60.0).abs() < 5.0,
            "at {at}: {shown:.1}"
        );
        let i = f.out.t_ns.len() - 1;
        assert_eq!(f.out.flags[i] & O_MOVE_UNCONFIRMED, 0, "at {at}");
    }
    assert_eq!(tracker_stats(&f.t).jump_rejected, 0);
}
