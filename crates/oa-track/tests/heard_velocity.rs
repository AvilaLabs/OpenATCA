//! Made-up cases of the velocity shown of a track whose aircraft reports its own: it is that of the
//! newest report, whatever the filter made of it, and the row the alerts read is not touched.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::*;
use oa_track::{
    output_new, source_contract::ReportKind, tracker_advance, tracker_new, tracker_shown_velocity,
    tracker_stats, tracker_update, Measurement, TrackOutput, Tracker, M_HAS_VEL, M_RADAR_PLOT,
};

const ADDR: u32 = 0xABC125;
/// The velocity sigma live input gives a report of unknown accuracy, m/s.
const LOOSE: f64 = 10.0;

struct Flight {
    t: Tracker,
    out: TrackOutput,
    rng: Rng,
}

impl Flight {
    /// A track of `man` heard each second to `until` with velocities of sigma `vel`.
    fn new(man: &Manoeuvre, until: u32, vel: f64) -> Flight {
        let cfg = big_config();
        let mut f = Flight {
            t: tracker_new(&cfg).unwrap(),
            out: output_new(cfg.out_capacity),
            rng: Rng(7),
        };
        for at in 0..=until {
            f.report(man, at, vel, |_| {});
        }
        f
    }

    /// The aircraft's own report of second `at` of `man`, changed by `edit`; its velocity.
    fn report(
        &mut self,
        man: &Manoeuvre,
        at: u32,
        vel: f64,
        edit: impl Fn(&mut Measurement),
    ) -> (f64, f64) {
        let truth = man.at_lagged_velocity(f64::from(at), 0.0, 0.0);
        let (at, rng) = (f64::from(at), &mut self.rng);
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

    /// The row of second `at`, and what is shown of it where that is not the row's own.
    fn at(&mut self, at: u32) -> ((f32, f32), Option<(f32, f32)>) {
        let at_ns = i64::from(at) * 1_000_000_000;
        tracker_advance(&mut self.t, at_ns, &mut self.out);
        let i = self.out.t_ns.len() - 1;
        let row = (self.out.vel_east_mps[i], self.out.vel_north_mps[i]);
        (row, tracker_shown_velocity(&self.t, ADDR, at_ns))
    }

    /// The speed and heading shown at second `at`.
    fn shown(&mut self, at: u32) -> (f64, f64) {
        let (row, shown) = self.at(at);
        polar(shown.unwrap_or(row))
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

/// 100 m/s east for 60 s, then a turn to the south at 3 deg/s.
fn turning() -> Manoeuvre {
    Manoeuvre::turning(100.0, 90.0, 60.0, 150.0, 3.0)
}

// Derivation: a track 100 m/s east for 60 s, then a report of 130 m/s whose velocity is of unknown
// accuracy (10 m/s): the filter weighs it little and its row stays under 120. The way flown in the 2 s
// before it is 30 m/s less, within 3 times the errors (13 m/s) and 5 more: the 130 is shown.
// REQ: OA-TRK-493
#[test]
fn a_velocity_the_filter_weighed_too_little_is_shown() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let mut f = Flight::new(&man, 60, SIGMA_VEL);
    let said = f.report(&man, 61, LOOSE, |m| {
        (m.vel_east_mps, m.vel_north_mps) = (130.0, 0.0);
    });
    let (row, shown) = f.at(61);
    assert!(polar(row).0 < 120.0, "{row:?}");
    let (speed, heading) = polar(shown.unwrap());
    assert!((speed - said.0).abs() < 0.1, "{speed:.2}");
    assert!(turned(said.1, heading).abs() < 2.0, "{heading:.2}");
}

// Derivation: the aircraft turned at 3 deg/s and its last report before a silence says 45 degrees
// of it. Shown is that velocity turned by the second it is old and by one more, 6 degrees at most,
// two, ten and twenty seconds on alike; the row turns on by over 15.
// REQ: OA-TRK-493
#[test]
fn a_silence_shows_the_last_velocity_heard() {
    let mut f = Flight::new(&turning(), 74, SIGMA_VEL);
    let said = f.report(&turning(), 75, SIGMA_VEL, |_| {});
    for at in [77, 85, 95] {
        let (row, shown) = f.at(at);
        let (speed, heading) = polar(shown.unwrap());
        let by = turned(said.1, heading);
        assert!(
            (speed - said.0).abs() < 0.1 && (-0.1..8.0).contains(&by),
            "{at}: {by:.1}"
        );
        assert!(
            at < 85 || turned(said.1, polar(row).1) > 15.0,
            "{at}: {row:?}"
        );
    }
}

// Derivation: 200 m/s east, then 3 s later a report 300 m to the left of the way, over the 160 m or so
// the gate allows: refused. The way flown to it is 200 m/s east and 100 north, which bears out the
// velocity it states (60 degrees), and that is shown. The same report from a TIS-B station, or with a
// velocity the other way, leaves the last one heard, east.
// REQ: OA-TRK-493
#[test]
fn a_velocity_whose_position_the_filter_refused_is_shown() {
    let man = Manoeuvre::straight(200.0, 90.0);
    let left = |m: &mut Measurement| {
        m.lat_e7 += 27_000;
        (m.vel_east_mps, m.vel_north_mps) = (190.0, 110.0);
    };
    let tisb = |m: &mut Measurement| {
        left(m);
        m.sensor = ReportKind::Tisb.sensor();
    };
    let away = |m: &mut Measurement| {
        left(m);
        (m.vel_east_mps, m.vel_north_mps) = (-200.0, 0.0);
    };
    let cases: [(&dyn Fn(&mut Measurement), f64); 3] =
        [(&left, 59.9), (&tisb, 90.0), (&away, 90.0)];
    for (edit, heading) in cases {
        let mut f = Flight::new(&man, 60, SIGMA_VEL);
        f.report(&man, 63, SIGMA_VEL, edit);
        assert_eq!(tracker_stats(&f.t).jump_rejected, 1);
        let shown = f.shown(63);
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
        let mut f = Flight::new(&man, 60, SIGMA_VEL);
        f.report(&man, 61, SIGMA_VEL, |m| {
            let (s, c) = by.to_radians().sin_cos();
            let (e, n) = (f64::from(m.vel_east_mps), f64::from(m.vel_north_mps));
            m.vel_east_mps = (e * c - n * s) as f32;
            m.vel_north_mps = (n * c + e * s) as f32;
        });
        assert_eq!(f.at(61).1, None, "{by}");
        f.report(&man, 62, SIGMA_VEL, |_| {});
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
    let cases: [(&dyn Fn(&mut Measurement), u32, bool); 3] =
        [(&bare, 62, false), (&plot, 63, true), (&plot, 65, false)];
    for (edit, at, stands) in cases {
        let mut f = Flight::new(&man, 60, SIGMA_VEL);
        f.report(&man, 61, SIGMA_VEL, |_| {});
        f.report(&man, at, SIGMA_VEL, edit);
        assert_eq!(f.at(at).1.is_some(), stands, "{at}");
    }
}

// Derivation: the rows are the filter's. A run in which every second's shown velocity is asked for
// gives them to the bit as one in which none is, and so does the tracker after it.
// REQ: OA-TRK-493
#[test]
fn asking_for_the_shown_velocity_changes_no_row() {
    let rows = |ask: bool| {
        let mut f = Flight::new(&turning(), 60, LOOSE);
        for at in 61..=75 {
            f.report(&turning(), at, LOOSE, |_| {});
            if ask {
                assert!(
                    tracker_shown_velocity(&f.t, ADDR, i64::from(at) * 1_000_000_000).is_some()
                );
            }
        }
        tracker_advance(&mut f.t, 90_000_000_000, &mut f.out);
        (
            f.out.vel_east_mps.clone(),
            f.out.lat_e7.clone(),
            *tracker_stats(&f.t),
        )
    };
    assert_eq!(rows(true), rows(false));
}
