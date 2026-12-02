//! What a resynchronisation does to the vertical channel (OA-TRK-414). A resync is triggered by
//! horizontal reports the gate refused; a vertical channel that still agrees is carried through
//! it, so a descent is not read as level for a while after a horizontal restart.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_track::{
    output_len, params::RATE_KNOWN_MAX_STD_FPS, tracker_stats, Measurement, TrackOutput,
    DEFAULT_CONFIG, O_HAS_ALT,
};

const DESCENT_FPM: f64 = 1_283.0;
/// The two aircraft's altitudes differ by this much throughout, as the demo's pair did.
const SEPARATION_FT: f64 = 1_150.0;
const REACQUIRE_OFFSET_M: f64 = 1_500.0;

/// An aircraft at `n0` metres north flying east (`dir` 1) or west (`dir` -1) at 200 m/s,
/// descending at 1,283 fpm from `alt0_ft`; after `t_back` seconds it is `REACQUIRE_OFFSET_M`
/// further north (a gap in its reports hides how it got there).
fn truth(t: f64, dir: f64, n0: f64, alt0_ft: f64, t_back: f64) -> Truth {
    Truth {
        e: dir * 200.0 * t,
        n: n0 + if t >= t_back { REACQUIRE_OFFSET_M } else { 0.0 },
        ve: dir * 200.0,
        vn: 0.0,
        alt_ft: alt0_ft - DESCENT_FPM / 60.0 * t,
        vrate_fpm: -DESCENT_FPM,
    }
}

fn reports(addr: u32, dir: f64, n0: f64, alt0_ft: f64, rng: &mut Rng) -> Vec<Measurement> {
    let t_back = 35.0;
    (0..=20)
        .chain(35..=50)
        .map(|t| {
            let t = f64::from(t);
            let tr = truth(t, dir, n0, alt0_ft, t_back);
            measure(
                &frame0(),
                addr,
                t,
                &tr,
                SIGMA_POS,
                Some(SIGMA_VEL),
                true,
                rng,
            )
        })
        .collect()
}

/// The rows of `addr` from `from_ns` to the last report (50 s; a coasting track's rate variance
/// grows by itself after that): (time, altitude ft, rate fpm, rate variance).
fn rows_of(out: &TrackOutput, addr: u32, from_ns: i64) -> Vec<(i64, f32, f32, f32)> {
    (0..output_len(out))
        .filter(|&i| {
            out.addr[i] == addr
                && out.t_ns[i] >= from_ns
                && out.t_ns[i] <= 50_000_000_000
                && out.flags[i] & O_HAS_ALT != 0
        })
        .map(|i| {
            (
                out.t_ns[i],
                out.alt_ft[i],
                out.vrate_fpm[i],
                out.vrate_var_fps2[i],
            )
        })
        .collect()
}

// Two aircraft descending together about 1,150 ft apart, a horizontal resync on both: neither
// loses its vertical rate, so the vertical separation read from their rows stays what it is.
// REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
#[test]
fn two_aircraft_descending_together_keep_their_vertical_rate_through_a_horizontal_resync() {
    let (a, b) = (0xA0_0001, 0xA0_0002);
    let mut rng = Rng(5);
    let mut ms = reports(a, 1.0, 0.0, 6_400.0, &mut rng);
    ms.extend(reports(b, -1.0, 700.0, 6_400.0 - SEPARATION_FT, &mut rng));
    ms.sort_by_key(|m| m.toa_ns);
    let (t, out) = run(&big_config(), &ms, 60.0);
    let st = tracker_stats(&t);
    assert_eq!(DEFAULT_CONFIG.resync_consistent_k, 2);
    assert_eq!(st.resyncs, 2, "{st:?}");
    let from = 36_000_000_000;
    let (ra, rb) = (rows_of(&out, a, from), rows_of(&out, b, from));
    assert!(ra.len() > 10 && ra.len() == rb.len());
    for (x, y) in ra.iter().zip(&rb) {
        assert_eq!(x.0, y.0);
        for row in [x, y] {
            // Known (the rate's std within the limit) and the descent, not level.
            assert!(
                f64::from(row.3) <= RATE_KNOWN_MAX_STD_FPS * RATE_KNOWN_MAX_STD_FPS,
                "{row:?}"
            );
            assert!((f64::from(row.2) + DESCENT_FPM).abs() < 150.0, "{row:?}");
        }
        // What CA's vertical test reads: the altitude difference and the rate difference.
        assert!(
            (f64::from(y.1 - x.1).abs() - SEPARATION_FT).abs() < 150.0,
            "{x:?} {y:?}"
        );
        assert!(f64::from(y.2 - x.2).abs() < 150.0, "{x:?} {y:?}");
    }
}

// The same resync with the altitude also jumped 3,000 ft: the vertical channel restarts, and no
// rate is published as known until it reconverges.
// REQ: OA-TRK-007, OA-TRK-355, OA-TRK-414
#[test]
fn a_resync_where_the_altitude_also_jumped_publishes_no_known_rate_until_it_reconverges() {
    let a = 0xA0_0003;
    let mut rng = Rng(9);
    let mut ms = reports(a, 1.0, 0.0, 6_400.0, &mut rng);
    for m in &mut ms {
        if m.toa_ns >= 35_000_000_000 {
            m.alt_ft += 3_000;
        }
    }
    let (t, out) = run(&big_config(), &ms, 60.0);
    assert_eq!(tracker_stats(&t).resyncs, 1);
    // The first report after the gap is a large move whose altitude the filter refuses: another
    // aircraft on the address, so the filter restarts at it (35 s), not two reports later when the
    // run of refused reports used to re-anchor it (moves_alt_restarted, OA-TRK-414).
    assert_eq!(tracker_stats(&t).moves_alt_restarted, 1);
    // From the report that restarted the filter (35 s).
    let rows = rows_of(&out, a, 35_000_000_000);
    let known = |r: &(i64, f32, f32, f32)| f64::from(r.3) <= RATE_KNOWN_MAX_STD_FPS.powi(2);
    // The rows made by the restart itself carry an unknown rate (the prior: level, 180 (ft/s)^2)
    // ...
    let first: Vec<_> = rows.iter().take_while(|r| !known(r)).collect();
    assert!(!first.is_empty(), "{rows:?}");
    // ... and it is known again by the end of the reports.
    assert!(known(rows.last().unwrap()), "{:?}", rows.last());
    // A rate is never published as known while the altitude it belongs to is the old one.
    for r in &rows {
        assert!(f64::from(r.1) > 8_000.0, "{r:?}");
    }
}
