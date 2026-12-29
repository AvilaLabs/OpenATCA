//! Made-up cases of a report that comes after a gap far from where the track expects it: its miss of
//! position is not read as a speed the aircraft never flew.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::*;
use oa_geo::aeqd::project;
use oa_track::{
    output_clear, output_new, tracker_advance, tracker_new, tracker_stats, tracker_update,
    TrackOutput, Tracker,
};

const ADDR: u32 = 0xABC123;
/// The velocity sigma live input gives a report of unknown accuracy, m/s.
const LOOSE: f64 = 10.0;

/// The report stamped `at` with the position of second `of` of `man` and, if `vel`, its velocity.
fn report(
    t: &mut Tracker,
    out: &mut TrackOutput,
    rng: &mut Rng,
    man: &Manoeuvre,
    [at, of]: [u32; 2],
    vel: Option<f64>,
) {
    let truth = man.at_lagged_velocity(f64::from(of), 0.0, 0.0);
    let m = measure(
        &frame0(),
        ADDR,
        f64::from(at),
        &truth,
        SIGMA_POS,
        vel,
        false,
        rng,
    );
    tracker_update(t, &with_lag(m), out);
}

// Derivation: 100 m/s east, reports each second to 60 s, then one at 72 s. Where it stands as far
// ahead as 82 s would put it, the 1,000 m over 12 s would raise the speed by far more than 40 kt
// (20.6 m/s) over the 100 the report states: the report's velocity is taken. The position goes to
// the report all the same, and nothing begins again. A report with no velocity is as before: the
// miss raises the speed.
// REQ: OA-TRK-494
#[test]
fn a_report_far_off_after_a_gap_does_not_move_the_speed() {
    let man = Manoeuvre::straight(100.0, 90.0);
    for (vel, taken) in [(Some(LOOSE), true), (None, false)] {
        let cfg = big_config();
        let mut t = tracker_new(&cfg).unwrap();
        let mut out = output_new(cfg.out_capacity);
        let mut rng = Rng(7);
        for at in 0..=60 {
            report(&mut t, &mut out, &mut rng, &man, [at, at], Some(LOOSE));
        }
        report(&mut t, &mut out, &mut rng, &man, [72, 82], vel);
        tracker_advance(&mut t, 73_000_000_000, &mut out);
        let i = out.t_ns.len() - 1;
        let speed = f64::from(out.vel_east_mps[i]).hypot(f64::from(out.vel_north_mps[i]));
        // The report's own speed, noise and all, is within 20 m/s of the truth.
        assert_eq!((speed - 100.0).abs() < 20.6, taken, "{speed:.1}");
        // 8,200 m east is where the report stands; the track was expected near 7,200.
        let (lat, lon) = (
            f64::from(out.lat_e7[i]) / 1e7,
            f64::from(out.lon_e7[i]) / 1e7,
        );
        let (east, _) = project(&frame0(), lat, lon);
        assert!(east > 8_000.0, "{east:.0}");
        assert_eq!(tracker_stats(&t).resyncs, 0);
    }
}

// Derivation: the report of 68 s arrives after that of 72, whose miss is then put to the rule again
// over 4 s where it was 12: the filter comes to what the reports in order give, bit for bit.
// REQ: OA-TRK-494
#[test]
fn a_late_report_across_a_gap_comes_to_the_filter_of_the_reports_in_order() {
    let man = Manoeuvre::straight(100.0, 90.0);
    let run = |late: bool| {
        let cfg = big_config();
        let mut t = tracker_new(&cfg).unwrap();
        let mut out = output_new(cfg.out_capacity);
        let mut end = [[68, 68], [72, 82]];
        if late {
            end.reverse();
        }
        for at in (0..=60).map(|at| [at, at]).chain(end) {
            // Each report its own noise, whatever the order.
            let mut rng = Rng(7 + u64::from(at[0]));
            report(&mut t, &mut out, &mut rng, &man, at, Some(LOOSE));
        }
        output_clear(&mut out);
        tracker_advance(&mut t, 73_000_000_000, &mut out);
        let i = out.t_ns.len() - 1;
        let (east, north) = (out.vel_east_mps[i], out.vel_north_mps[i]);
        let row = (out.lat_e7[i], out.lon_e7[i], east, north);
        (row, *tracker_stats(&t))
    };
    let ((row, _), (late, stats)) = (run(false), run(true));
    assert_eq!(late, row);
    assert!(stats.refiltered >= 1 && stats.late_window == 0, "{stats:?}");
    assert!((row.2 - 100.0).abs() < 20.6);
}
