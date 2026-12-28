//! Made-up cases of the velocity to show of a coasting track: a turn is not carried on past the time
//! a report is due, and between two plots of a radar it is. The row's own velocity, which the alerts
//! read, is carried on as before.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_advance, tracker_new, tracker_set_expected_interval,
    tracker_shown_velocity, tracker_update, TrackOutput, Tracker, M_RADAR_PLOT,
};

const ADDR: u32 = 0xABC123;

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

    /// One report at second `at` of `man`: a position with its velocity, or a radar's plot.
    fn report(&mut self, man: &Manoeuvre, at: u32, plot: bool) {
        let truth = man.at_lagged_velocity(f64::from(at), 0.0, 0.0);
        let mut m = measure(
            &frame0(),
            ADDR,
            f64::from(at),
            &truth,
            SIGMA_POS,
            (!plot).then_some(SIGMA_VEL),
            false,
            &mut self.rng,
        );
        if plot {
            m.flags |= M_RADAR_PLOT;
        } else {
            m = with_lag(m);
        }
        tracker_update(&mut self.t, &m, &mut self.out);
    }

    /// The speed (m/s) and heading (degrees) of the row of second `at`, and those shown of it.
    fn at(&mut self, at: u32) -> ((f64, f64), (f64, f64)) {
        let at_ns = i64::from(at) * 1_000_000_000;
        tracker_advance(&mut self.t, at_ns, &mut self.out);
        let i = self.out.t_ns.len() - 1;
        let row = (self.out.vel_east_mps[i], self.out.vel_north_mps[i]);
        let shown = tracker_shown_velocity(&self.t, ADDR, at_ns).unwrap_or(row);
        let polar = |(ve, vn): (f32, f32)| {
            let (ve, vn) = (f64::from(ve), f64::from(vn));
            (ve.hypot(vn), ve.atan2(vn).to_degrees().rem_euclid(360.0))
        };
        (polar(row), polar(shown))
    }

    /// The speed and heading shown at second `at`.
    fn shown(&mut self, at: u32) -> (f64, f64) {
        self.at(at).1
    }
}

/// Degrees from `from` to `to`, clockwise positive.
fn turned(from: f64, to: f64) -> f64 {
    (to - from + 540.0).rem_euclid(360.0) - 180.0
}

// Derivation: 3 deg/s, reports each second to 90 s, then none. Shown 1.5 s of turn at most, the
// heading is within 8 degrees of the last report's ten seconds on, and the same ten seconds after
// that; the row's own, carried on, is over 15 degrees past. When the reports come back the turn is
// shown again.
// REQ: OA-TRK-493
#[test]
fn a_turn_is_not_carried_on_when_the_reports_stop() {
    let man = Manoeuvre::turning(100.0, 90.0, 30.0, 150.0, 3.0);
    let mut f = Flight::new();
    for at in 0..=90 {
        f.report(&man, at, false);
    }
    let (_, last) = f.shown(90);
    let ((_, carried), (_, ten)) = f.at(100);
    assert!(turned(last, ten).abs() < 8.0, "{last:.1} {ten:.1}");
    assert!(turned(last, carried) > 15.0, "{last:.1} {carried:.1}");
    let (_, twenty) = f.shown(110);
    assert!(turned(ten, twenty).abs() < 0.5, "{ten:.1} {twenty:.1}");
    for at in 111..=125 {
        f.report(&man, at, false);
    }
    let (speed, back) = f.shown(125);
    let truth = man.at(125.0, 0.0, 0.0);
    let heading = truth.ve.atan2(truth.vn).to_degrees();
    assert!(
        (speed - 100.0).abs() < 5.0 && turned(heading, back).abs() < 8.0,
        "{speed:.1} {back:.1} {heading:.1}"
    );
}

// Derivation: an aircraft going straight keeps 100 m/s east through twenty seconds of no reports.
// REQ: OA-TRK-493
#[test]
fn a_straight_coast_shows_what_it_showed() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::new();
    for at in 0..=60 {
        f.report(&man, at, false);
    }
    for at in [61, 65, 70, 80] {
        let (speed, heading) = f.shown(at);
        assert!(
            (speed - 100.0).abs() < 3.0 && turned(90.0, heading).abs() < 3.0,
            "{at}: {speed:.1} {heading:.1}"
        );
    }
}

// Derivation: a track its radar plots every 5 or 12 s has that for its expected interval, so
// between two plots the turn is carried on as before: more than half of 3 deg/s over the time.
// REQ: OA-TRK-493
#[test]
fn between_two_plots_of_a_radar_the_turn_goes_on() {
    let man = Manoeuvre::turning(100.0, 90.0, 30.0, 150.0, 3.0);
    for period in [5, 12] {
        let mut f = Flight::new();
        for at in 0..=60 {
            f.report(&man, at, false);
        }
        assert!(tracker_set_expected_interval(
            &mut f.t,
            ADDR,
            i64::from(period) * 1_000_000_000
        ));
        for at in (60 + period..=60 + 3 * period).step_by(period as usize) {
            f.report(&man, at, true);
        }
        let plot = 60 + 3 * period;
        let (_, early) = f.shown(plot + 1);
        let (_, late) = f.shown(plot + period - 1);
        let carried = 1.5 * f64::from(period - 2);
        assert!(
            turned(early, late) > carried,
            "{period} s: {early:.1} {late:.1}"
        );
    }
}
