//! Made-up cases of a report the position gate refuses though its own velocity explains where it is:
//! an aircraft that turned hard since the track's last update.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::*;
use oa_track::{
    output_new, tracker_advance, tracker_new, tracker_stats, tracker_update, Measurement,
    M_RADAR_PLOT, O_REACQUIRED,
};

/// The last report of a track that flew 200 m/s east for 20 s, `gap` s after it: `miss` metres (east,
/// north) from where the track expects it, flying `vel`. What the tracker then has of
/// `(jump_rejected, resyncs)`, the velocity of its newest row, and whether a row since the report
/// says the track was found again.
fn after(
    gap: f64,
    miss: [f64; 2],
    vel: [f64; 2],
    edit: impl Fn(&mut Measurement),
) -> ((u64, u64), [f64; 2], bool) {
    let cfg = big_config();
    let mut t = tracker_new(&cfg).unwrap();
    let mut out = output_new(cfg.out_capacity);
    let mut rng = Rng(7);
    let mut give = |t_s: f64, e: f64, n: f64, v: [f64; 2], edit: &dyn Fn(&mut Measurement)| {
        let truth = Truth {
            e,
            n,
            ve: v[0],
            vn: v[1],
            alt_ft: 35_000.0,
            vrate_fpm: 0.0,
        };
        let vel = Some(SIGMA_VEL);
        let mut m = measure(
            &frame0(),
            0xABC124,
            t_s,
            &truth,
            SIGMA_POS,
            vel,
            true,
            &mut rng,
        );
        edit(&mut m);
        tracker_update(&mut t, &m, &mut out);
    };
    for at in 0..=20 {
        give(
            f64::from(at),
            200.0 * f64::from(at),
            0.0,
            [200.0, 0.0],
            &|_| {},
        );
    }
    let at = 20.0 + gap;
    give(at, 200.0 * at + miss[0], miss[1], vel, &edit);
    tracker_advance(&mut t, ((at + 1.0) * 1e9) as i64, &mut out);
    let i = out.t_ns.len() - 1;
    let newest = [
        f64::from(out.vel_east_mps[i]),
        f64::from(out.vel_north_mps[i]),
    ];
    let s = tracker_stats(&t);
    // The mark of a track found again is on the row of the update alone.
    let mut rows = out.t_ns.iter().zip(&out.flags);
    let again = rows.any(|(&t, f)| t >= (at * 1e9) as i64 && f & O_REACQUIRED != 0);
    ((s.jump_rejected, s.resyncs), newest, again)
}

/// 200 m/s turned from east to north: the change is 200 m/s to the west and 200 to the north.
const NORTH: [f64; 2] = [0.0, 200.0];
const NOTHING: fn(&mut Measurement) = |_| {};

// Derivation: 3 s after the last report the aircraft flies north, and stands 300 m west and 300 m
// north of where straight flight would have it. The gate allows 5.25 times the errors, the 22.5 m of
// 5 m/s^2 over 3 s and the 14.6 m of 73 ms at 200 m/s, some 160 m against 424. The change flown over
// 3 s is 849 m that way: the track begins again at the report with the velocity it states, and its
// row says so.
// REQ: OA-TRK-342
#[test]
fn a_refused_report_whose_velocity_explains_its_place_begins_the_track_again_there() {
    let (counts, v, again) = after(3.0, [-300.0, 300.0], NORTH, NOTHING);
    assert_eq!(counts, (0, 1));
    assert!(v[0].abs() < 5.0 && (v[1] - 200.0).abs() < 5.0, "{v:?}");
    assert!(again);
}

/// What a case is called, its gap, miss and velocity, and what else is changed in the report.
type Case<'a> = (
    &'a str,
    f64,
    [f64; 2],
    [f64; 2],
    &'a dyn Fn(&mut Measurement),
);

// Derivation: each case differs from the one taken above in one thing. The miss points the other way,
// or across the change (90 degrees); it is longer than the change flown and the errors (over 1 s 283 m
// and about 5 times 14 m, against 424); the velocity is the old one, or of an accuracy nobody stated;
// the report is a radar plot, or has no velocity.
// REQ: OA-TRK-342
#[test]
fn a_miss_the_velocity_does_not_explain_is_refused_as_before() {
    let out = [-300.0, 300.0];
    let unstated = |m: &mut Measurement| m.vel_cov_m2s2 = [100.0, 0.0, 100.0];
    let cases: [Case; 7] = [
        ("the other way", 3.0, [300.0, -300.0], NORTH, &NOTHING),
        ("across", 3.0, [300.0, 300.0], NORTH, &NOTHING),
        ("too long for the time", 1.0, out, NORTH, &NOTHING),
        ("the old velocity", 3.0, out, [200.0, 0.0], &NOTHING),
        ("velocity accuracy not stated", 3.0, out, NORTH, &unstated),
        ("radar plot", 3.0, out, NORTH, &|m| m.flags |= M_RADAR_PLOT),
        ("no velocity", 3.0, out, NORTH, &|m| {
            m.flags &= !oa_track::M_HAS_VEL
        }),
    ];
    for (name, gap, miss, vel, edit) in cases {
        let (counts, v, _) = after(gap, miss, vel, edit);
        assert_eq!(counts, (1, 0), "{name}");
        assert!(
            (v[0] - 200.0).abs() < 5.0 && v[1].abs() < 5.0,
            "{name}: {v:?}"
        );
    }
}
