//! Made-up cases of the velocity to show of a track. Where its aircraft reports its own, that of the
//! newest report, whatever the filter made of it; else a turn is not carried on past the time a
//! report is due, and between two plots of a radar it is. The row's own velocity, which the alerts
//! read, is as before.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::*;
use oa_track::{
    output_new, source_contract::ReportKind, tracker_advance, tracker_new,
    tracker_set_expected_interval, tracker_shown_velocity, tracker_stats, tracker_update,
    Measurement, TrackOutput, Tracker, M_HAS_VEL, M_RADAR_PLOT,
};

const ADDR: u32 = 0xABC123;
/// The velocity sigma live input gives a report of unknown accuracy, m/s.
const LOOSE: f64 = 10.0;
/// What a case changes of a report.
type Edit<'a> = &'a dyn Fn(&mut Measurement);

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

    /// A track of `man` heard each second to `until` with velocities of sigma `vel`.
    fn heard(man: &Manoeuvre, until: u32, vel: f64) -> Flight {
        let mut f = Flight::new();
        for at in 0..=until {
            f.own(man, at, vel, |_| {});
        }
        f
    }

    /// The aircraft's own report of second `at` of `man`, changed by `edit`; its velocity.
    fn own(
        &mut self,
        man: &Manoeuvre,
        at: u32,
        vel: f64,
        edit: impl Fn(&mut Measurement),
    ) -> (f64, f64) {
        let (at, rng) = (f64::from(at), &mut self.rng);
        let truth = man.at_lagged_velocity(at, 0.0, 0.0);
        let m = measure(
            &frame0(),
            ADDR,
            at,
            &truth,
            SIGMA_POS,
            Some(vel),
            false,
            rng,
        );
        let mut m = with_lag(m);
        m.sensor = ReportKind::Direct.sensor();
        edit(&mut m);
        tracker_update(&mut self.t, &m, &mut self.out);
        polar((m.vel_east_mps, m.vel_north_mps))
    }

    /// The velocity of the row of second `at`, and what is shown of it where that is another.
    fn row_at(&mut self, at: u32) -> ((f32, f32), Option<(f32, f32)>) {
        let at_ns = i64::from(at) * 1_000_000_000;
        tracker_advance(&mut self.t, at_ns, &mut self.out);
        let i = self.out.t_ns.len() - 1;
        let row = (self.out.vel_east_mps[i], self.out.vel_north_mps[i]);
        (row, tracker_shown_velocity(&self.t, ADDR, at_ns))
    }

    /// The speed (m/s) and heading (degrees) of the row of second `at`, and those shown of it.
    fn at(&mut self, at: u32) -> ((f64, f64), (f64, f64)) {
        let (row, shown) = self.row_at(at);
        (polar(row), polar(shown.unwrap_or(row)))
    }

    /// The speed and heading shown at second `at`.
    fn shown(&mut self, at: u32) -> (f64, f64) {
        self.at(at).1
    }
}

/// Speed (m/s) and heading (degrees).
fn polar((ve, vn): (f32, f32)) -> (f64, f64) {
    let (ve, vn) = (f64::from(ve), f64::from(vn));
    (ve.hypot(vn), ve.atan2(vn).to_degrees().rem_euclid(360.0))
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

// Derivation: a track 100 m/s east for 60 s, then a report of 130 m/s whose velocity is of unknown
// accuracy (10 m/s): the filter weighs it little and its row stays under 120. The way flown in the 2 s
// before it is 30 m/s less, within 3 times the errors (13 m/s) and 5 more: the 130 is shown.
// REQ: OA-TRK-493
#[test]
fn a_velocity_the_filter_weighed_too_little_is_shown() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::heard(&man, 60, SIGMA_VEL);
    let said = f.own(&man, 61, LOOSE, |m| {
        (m.vel_east_mps, m.vel_north_mps) = (130.0, 0.0);
    });
    let (row, shown) = f.row_at(61);
    assert!(polar(row).0 < 120.0, "{row:?}");
    let (speed, heading) = polar(shown.unwrap());
    assert!((speed - said.0).abs() < 0.1, "{speed:.2}");
    assert!(turned(said.1, heading).abs() < 2.0, "{heading:.2}");
}

/// 100 m/s east for 60 s, then a turn to the south at 3 deg/s.
fn turning() -> Manoeuvre {
    Manoeuvre::turning(100.0, 90.0, 60.0, 150.0, 3.0)
}

// Derivation: the aircraft turned at 3 deg/s and its last report before a silence says 45 degrees
// of it. Shown is that velocity turned by the second it is old and by one more, 6 degrees at most,
// two, ten and twenty seconds on alike; the row turns on by over 15.
// REQ: OA-TRK-493
#[test]
fn a_silence_shows_the_last_velocity_heard() {
    let mut f = Flight::heard(&turning(), 74, SIGMA_VEL);
    let said = f.own(&turning(), 75, SIGMA_VEL, |_| {});
    for at in [77, 85, 95] {
        let (row, shown) = f.row_at(at);
        let (speed, heading) = polar(shown.unwrap());
        let [by, on] = [heading, polar(row).1].map(|heading| turned(said.1, heading));
        assert!((speed - said.0).abs() < 0.1, "{at}: {speed:.2}");
        assert!((-0.1..8.0).contains(&by), "{at}: {by:.1}");
        assert!(at < 85 || on > 15.0, "{at}: {on:.1}");
    }
}

// Derivation: 200 m/s east, then 4 s later (past 3 s no velocity widens the gate) a report 760 m to
// the left of the way, which the gate refuses. The way flown to it is 200 m/s east and 190 north,
// which bears out the velocity it states (45 degrees), and that is shown. The same report from a TIS-B station, or with a
// velocity the other way, leaves the last one heard, east.
// REQ: OA-TRK-493
#[test]
fn a_velocity_whose_position_the_filter_refused_is_shown() {
    let man = Manoeuvre::straight(200.0, 90.0);
    let left = |m: &mut Measurement| {
        m.lat_e7 += 68_000;
        (m.vel_east_mps, m.vel_north_mps) = (190.0, 190.0);
    };
    let tisb = |m: &mut Measurement| {
        left(m);
        m.sensor = ReportKind::Tisb.sensor();
    };
    let away = |m: &mut Measurement| {
        left(m);
        (m.vel_east_mps, m.vel_north_mps) = (-200.0, 0.0);
    };
    let cases: [(Edit, f64); 3] = [(&left, 45.0), (&tisb, 90.0), (&away, 90.0)];
    for (edit, heading) in cases {
        let mut f = Flight::heard(&man, 60, SIGMA_VEL);
        f.own(&man, 64, SIGMA_VEL, edit);
        assert_eq!(tracker_stats(&f.t).jump_rejected, 1);
        let shown = f.shown(64);
        assert!(turned(heading, shown.1).abs() < 4.0, "{heading}: {shown:?}");
    }
}

// Derivation: a report in the right place whose velocity is turned by 40 or 90 degrees. The way
// flown in the 2 s before it is within 3 times the errors (some 9 m/s each, and 5 for a turn, 32 in
// all) of 200 m/s east, and 137 or 283 m/s off what it says: the filter's own is shown, and at the
// next report the aircraft's.
// REQ: OA-TRK-493
#[test]
fn a_velocity_the_way_flown_contradicts_is_not_shown() {
    let man = Manoeuvre::straight(200.0, 90.0);
    for by in [40.0_f64, 90.0] {
        let mut f = Flight::heard(&man, 60, SIGMA_VEL);
        f.own(&man, 61, SIGMA_VEL, |m| {
            let (s, c) = by.to_radians().sin_cos();
            let (e, n) = (f64::from(m.vel_east_mps), f64::from(m.vel_north_mps));
            m.vel_east_mps = (e * c - n * s) as f32;
            m.vel_north_mps = (n * c + e * s) as f32;
        });
        assert_eq!(f.row_at(61).1, None, "{by}");
        f.own(&man, 62, SIGMA_VEL, |_| {});
        let shown = f.shown(62);
        assert!(turned(90.0, shown.1).abs() < 3.0, "{by}: {shown:?}");
    }
}

// Derivation: what an aircraft said of its velocity stands until its next report, though that states
// none, and until a radar's plots have moved the filter on for over 3 s without it.
// REQ: OA-TRK-493
#[test]
fn a_report_with_no_velocity_or_the_plots_of_a_radar_end_what_was_heard() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let bare = |m: &mut Measurement| m.flags &= !M_HAS_VEL;
    let plot = |m: &mut Measurement| {
        bare(m);
        m.flags |= M_RADAR_PLOT;
        m.sensor = 1;
    };
    let cases: [(Edit, u32, bool); 3] = [(&bare, 62, false), (&plot, 63, true), (&plot, 65, false)];
    for (edit, at, stands) in cases {
        let mut f = Flight::heard(&man, 60, SIGMA_VEL);
        f.own(&man, 61, SIGMA_VEL, |_| {});
        f.own(&man, at, SIGMA_VEL, edit);
        assert_eq!(f.row_at(at).1.is_some(), stands, "{at}");
    }
}

// Derivation: the rows the alerts read are the filter's: those of a track whose own velocity is kept
// for the display are, to the bit, those of the same reports from a sensor nothing is kept of.
// REQ: OA-TRK-493
#[test]
fn what_is_heard_for_the_display_changes_no_row() {
    let rows = |own: bool| {
        let mut f = Flight::heard(&turning(), 60, SIGMA_VEL);
        for at in 61..=75 {
            f.own(&turning(), at, LOOSE, |m| {
                m.sensor = if own { m.sensor } else { 1 }
            });
        }
        assert_eq!(f.row_at(75).1.is_some(), own);
        tracker_advance(&mut f.t, 90_000_000_000, &mut f.out);
        (f.out.vel_east_mps, f.out.lat_e7, *tracker_stats(&f.t))
    };
    assert_eq!(rows(true), rows(false));
}
