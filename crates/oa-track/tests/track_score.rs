//! Known-answer tests of the track scorer (`oa_track::track_score`) on planted scenes: straight
//! flights in a plane about (40 N, 100 W), truth every 6 s and track rows every second, built
//! from the truth plus a stated defect. No real data.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_geo::aeqd::{frame_new, unproject, Frame};
use oa_track::esassp::{Esassp, TruthIdent};
use oa_track::track_score::{
    percentiles, score_tracks, score_tracks_ident, Scorecard, TruthPoint, DEFAULT_PARAMS,
};
use oa_track::{
    output_new, output_push, OutRow, TrackOutput, NO_ADDR, NO_IDENT, NO_IDENT_NS, O_HAS_ALT,
    O_TICK, RADAR_KEY_BASE,
};

const NS: i64 = 1_000_000_000;
const T0: i64 = 1_800_000_000 * NS;

/// A straight, level flight alive from `from_s` to `to_s`.
#[derive(Clone, Copy)]
struct Path {
    id: u32,
    e0: f64,
    n0: f64,
    ve: f64,
    vn: f64,
    alt_ft: f64,
    /// Climb, feet per minute.
    vrate_fpm: f64,
    from_s: i64,
    to_s: i64,
}

fn frame() -> Frame {
    frame_new(40.0, -100.0)
}

fn path(id: u32, n0: f64, from_s: i64, to_s: i64) -> Path {
    Path {
        id,
        e0: 0.0,
        n0,
        ve: 200.0,
        vn: 0.0,
        alt_ft: 30_000.0,
        vrate_fpm: 0.0,
        from_s,
        to_s,
    }
}

fn alt_at(p: &Path, t_s: i64) -> f64 {
    p.alt_ft + p.vrate_fpm / 60.0 * t_s as f64
}

fn at(p: &Path, t_s: i64) -> (f64, f64) {
    (p.e0 + p.ve * t_s as f64, p.n0 + p.vn * t_s as f64)
}

fn truth_of(paths: &[Path]) -> Vec<TruthPoint> {
    let f = frame();
    let mut v = Vec::new();
    for p in paths {
        let mut t = p.from_s;
        while t <= p.to_s {
            let (e, n) = at(p, t);
            let (lat, lon) = unproject(&f, e, n).unwrap();
            v.push(TruthPoint {
                id: p.id,
                t_ns: T0 + t * NS,
                lat_deg: lat,
                lon_deg: lon,
                alt_ft: alt_at(p, t),
            });
            t += 6;
        }
    }
    v
}

/// Rows of track `key` that follow `p` every `every_s` seconds from `from_s` to `to_s`, displaced
/// by `(de, dn, dalt)`; with `alt` false the altitude flag is clear (the value is still written).
fn follow_with(
    out: &mut TrackOutput,
    key: u32,
    p: &Path,
    (from_s, to_s, every_s): (i64, i64, usize),
    d: (f64, f64, f64),
    alt: bool,
) {
    let f = frame();
    for t in (from_s..=to_s).step_by(every_s) {
        let (e, n) = at(p, t);
        let (lat, lon) = unproject(&f, e + d.0, n + d.1).unwrap();
        output_push(
            out,
            &OutRow {
                t_ns: T0 + t * NS,
                addr: key,
                ident: NO_IDENT,
                ident_ns: NO_IDENT_NS,
                ident_conflict: 0,
                lat_e7: (lat * 1e7).round() as i32,
                lon_e7: (lon * 1e7).round() as i32,
                vel_east_mps: p.ve as f32,
                vel_north_mps: p.vn as f32,
                pos_cov_m2: [25.0, 0.0, 25.0],
                vel_cov_m2s2: [1.0, 0.0, 1.0],
                turn_rate_rps: 0.0,
                alt_ft: (alt_at(p, t) + d.2) as f32,
                alt_var_ft2: 100.0,
                vrate_fpm: p.vrate_fpm as f32,
                vrate_var_fps2: 1.0,
                mu_h: [1.0, 0.0],
                mu_v: [1.0, 0.0],
                flags: if alt { O_HAS_ALT } else { 0 },
            },
        );
    }
}

/// Rows of track `key` every second.
fn follow(out: &mut TrackOutput, key: u32, p: &Path, from_s: i64, to_s: i64, d: (f64, f64, f64)) {
    follow_with(out, key, p, (from_s, to_s, 1), d, true);
}

const EXACT: (f64, f64, f64) = (0.0, 0.0, 0.0);

fn score(paths: &[Path], out: &TrackOutput) -> Scorecard {
    score_tracks(&truth_of(paths), out, &DEFAULT_PARAMS)
}

fn out() -> TrackOutput {
    output_new(1 << 16)
}

// REQ: OA-TRK-422
#[test]
fn a_perfect_tracker_scores_zero_error_and_no_faults() {
    let ps = [
        path(1, 0.0, 0, 300),
        path(2, 20_000.0, 0, 300),
        path(3, 40_000.0, 60, 300),
    ];
    let mut o = out();
    for p in &ps {
        follow(&mut o, p.id + 100, p, p.from_s, p.to_s, EXACT);
    }
    let c = score(&ps, &o);
    assert_eq!(
        (c.aircraft, c.tracked, c.never_tracked, c.tracks),
        (3, 3, 0, 3)
    );
    // Only the 1e-7 degree rounding of a row remains: about a centimetre.
    for v in [c.horizontal_m.p50, c.horizontal_m.p95, c.horizontal_m.p99] {
        assert!(v < 0.02, "{v}");
    }
    assert_eq!((c.vertical_ft.p50, c.vertical_ft.p99), (0.0, 0.0));
    assert_eq!((c.first_track_s.p50, c.first_track_s.p99), (0.0, 0.0));
    assert_eq!(
        (c.drops, c.false_tracks, c.swaps, c.duplicate_tracks),
        (0, 0, 0, 0)
    );
    assert_eq!(c.duplicates_per_aircraft, 0.0);
    assert_eq!(c.horizontal_m.n, 51 + 51 + 41);
}

// REQ: OA-TRK-422
#[test]
fn the_order_of_the_truth_does_not_change_the_card() {
    let ps = [path(1, 0.0, 0, 120), path(2, 20_000.0, 0, 120)];
    let mut o = out();
    for p in &ps {
        follow(&mut o, p.id, p, 0, 120, (3.0, -4.0, 0.0));
    }
    let mut t = truth_of(&ps);
    let a = score_tracks(&t, &o, &DEFAULT_PARAMS);
    t.reverse();
    assert_eq!(a, score_tracks(&t, &o, &DEFAULT_PARAMS));
    // A 3-4-5 displacement is 5 m.
    assert!((a.horizontal_m.p50 - 5.0).abs() < 0.05, "{a:?}");
}

// REQ: OA-TRK-422
#[test]
fn a_planted_identity_swap_is_one_swap() {
    // Aircraft 1 flies the first half and 2 the second, 20 km apart; one track follows 1, then 2.
    let ps = [path(1, 0.0, 0, 150), path(2, 20_000.0, 156, 300)];
    let mut o = out();
    follow(&mut o, 7, &ps[0], 0, 150, EXACT);
    follow(&mut o, 7, &ps[1], 151, 300, EXACT);
    let c = score(&ps, &o);
    assert_eq!(
        (c.swaps, c.drops, c.false_tracks, c.duplicate_tracks),
        (1, 0, 0, 0)
    );
    assert_eq!((c.tracked, c.never_tracked), (2, 0));
}

// REQ: OA-TRK-422
#[test]
fn two_tracks_that_exchange_aircraft_are_two_swaps() {
    let ps = [path(1, 0.0, 0, 300), path(2, 20_000.0, 0, 300)];
    let mut o = out();
    follow(&mut o, 7, &ps[0], 0, 150, EXACT);
    follow(&mut o, 7, &ps[1], 151, 300, EXACT);
    follow(&mut o, 8, &ps[1], 0, 150, EXACT);
    follow(&mut o, 8, &ps[0], 151, 300, EXACT);
    let c = score(&ps, &o);
    assert_eq!((c.swaps, c.drops, c.false_tracks), (2, 0, 0));
}

// REQ: OA-TRK-422
#[test]
fn one_scoring_time_of_flicker_is_not_a_swap() {
    let ps = [path(1, 0.0, 0, 300), path(2, 20_000.0, 0, 300)];
    let mut o = out();
    follow(&mut o, 7, &ps[0], 0, 120, EXACT);
    // Aircraft 2's position for one scoring time only (rows at 126 s), then back to 1.
    follow(&mut o, 7, &ps[1], 121, 130, EXACT);
    follow(&mut o, 7, &ps[0], 131, 300, EXACT);
    follow(&mut o, 8, &ps[1], 0, 120, EXACT);
    follow(&mut o, 8, &ps[1], 131, 300, EXACT);
    let c = score(&ps, &o);
    assert_eq!(c.swaps, 0, "{c:?}");
}

// REQ: OA-TRK-422
#[test]
fn a_planted_ghost_is_one_false_track() {
    let ps = [path(1, 0.0, 0, 300)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 300, EXACT);
    // A track 60 km from the aircraft for 100 s.
    follow(&mut o, 99, &ps[0], 100, 200, (0.0, 60_000.0, 0.0));
    let c = score(&ps, &o);
    assert_eq!((c.false_tracks, c.tracks), (1, 2));
    assert_eq!((c.swaps, c.drops, c.duplicate_tracks), (0, 0, 0));
}

// REQ: OA-TRK-422
#[test]
fn a_track_at_the_wrong_altitude_is_false() {
    let ps = [path(1, 0.0, 0, 120)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, (0.0, 0.0, 600.0));
    let c = score(&ps, &o);
    assert_eq!((c.false_tracks, c.never_tracked), (1, 1));
}

// REQ: OA-TRK-422
#[test]
fn a_planted_gap_is_one_drop() {
    let ps = [path(1, 0.0, 0, 300)];
    let mut o = out();
    // No rows for 100..160 s: the track is not alive from 105 s to 160 s.
    follow(&mut o, 1, &ps[0], 0, 100, EXACT);
    follow(&mut o, 1, &ps[0], 160, 300, EXACT);
    let c = score(&ps, &o);
    assert_eq!((c.drops, c.false_tracks, c.swaps, c.tracked), (1, 0, 0, 1));
}

// REQ: OA-TRK-422
#[test]
fn a_gap_of_three_scans_or_less_is_not_a_drop() {
    let ps = [path(1, 0.0, 0, 300)];
    let mut o = out();
    // Last tracked time 102 s, next 138 s: exactly 3 scans (36 s), not more.
    follow(&mut o, 1, &ps[0], 0, 102, EXACT);
    follow(&mut o, 1, &ps[0], 138, 300, EXACT);
    // Rows at 102 s are alive until 107 s; the first scoring time without one is 108 s.
    assert_eq!(score(&ps, &o).drops, 0);
    // Four scans.
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 102, EXACT);
    follow(&mut o, 1, &ps[0], 150, 300, EXACT);
    assert_eq!(score(&ps, &o).drops, 1);
}

// REQ: OA-TRK-422
#[test]
fn a_track_lost_for_good_is_one_drop_and_a_hole_in_the_truth_is_none() {
    let ps = [path(1, 0.0, 0, 300)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 100, EXACT);
    assert_eq!(score(&ps, &o).drops, 1);
    // The truth itself is absent from 102 to 204 s: nothing can be dropped there.
    let halves = [path(1, 0.0, 0, 96), path(1, 0.0, 204, 300)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 96, EXACT);
    follow(&mut o, 1, &ps[0], 204, 300, EXACT);
    let c = score_tracks(&truth_of(&halves), &o, &DEFAULT_PARAMS);
    assert_eq!((c.drops, c.false_tracks), (0, 0));
}

// REQ: OA-TRK-422
#[test]
fn a_planted_duplicate_is_one_duplicate_and_not_a_false_track() {
    let ps = [path(1, 0.0, 0, 300), path(2, 20_000.0, 0, 300)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 300, EXACT);
    follow(&mut o, 2, &ps[1], 0, 300, EXACT);
    // A second track on aircraft 1, 300 m off, for the whole flight.
    follow(&mut o, 3, &ps[0], 0, 300, (0.0, 300.0, 0.0));
    let c = score(&ps, &o);
    assert_eq!(
        (
            c.duplicate_tracks,
            c.aircraft_with_duplicate,
            c.false_tracks,
            c.swaps
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(c.duplicates_per_aircraft, 0.5);
    // The primary is the nearer track, so the error stays tiny.
    assert!(c.horizontal_m.p99 < 0.02, "{c:?}");
}

// REQ: OA-TRK-422
#[test]
fn a_track_that_replaces_another_after_a_drop_is_not_a_duplicate() {
    let ps = [path(1, 0.0, 0, 300)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 100, EXACT);
    follow(&mut o, 2, &ps[0], 160, 300, EXACT);
    let c = score(&ps, &o);
    assert_eq!(
        (c.duplicate_tracks, c.drops, c.swaps, c.false_tracks),
        (0, 1, 0, 0)
    );
}

// REQ: OA-TRK-422
#[test]
fn position_error_and_time_to_first_track_have_the_planted_values() {
    let ps = [path(1, 0.0, 0, 300)];
    let mut o = out();
    // Starts 30 s late, 100 m north and 200 ft high throughout.
    follow(&mut o, 1, &ps[0], 30, 300, (0.0, 100.0, 200.0));
    let c = score(&ps, &o);
    for v in [c.horizontal_m.p50, c.horizontal_m.p95, c.horizontal_m.p99] {
        assert!((v - 100.0).abs() < 0.1, "{v}");
    }
    for v in [c.vertical_ft.p50, c.vertical_ft.p95, c.vertical_ft.p99] {
        assert_eq!(v, 200.0);
    }
    assert_eq!((c.first_track_s.p50, c.first_track_s.n), (30.0, 1));
    // A track that never appears: the aircraft is never tracked and has no drop.
    let c = score(&ps, &out());
    assert_eq!(
        (
            c.never_tracked,
            c.drops,
            c.first_track_s.n,
            c.horizontal_m.n
        ),
        (1, 0, 0, 0)
    );
}

// REQ: OA-TRK-422
#[test]
fn percentiles_are_nearest_rank() {
    let p = percentiles((1..=100).rev().map(f64::from).collect());
    assert_eq!((p.n, p.p50, p.p95, p.p99), (100, 50.0, 95.0, 99.0));
    let p = percentiles(vec![4.0, 1.0, f64::NAN, 3.0, 2.0]);
    assert_eq!((p.n, p.p50, p.p95, p.p99), (4, 2.0, 4.0, 4.0));
    assert_eq!(percentiles(Vec::new()), Default::default());
}

// REQ: OA-TRK-422
#[test]
fn the_card_renders_every_metric() {
    let ps = [path(1, 0.0, 0, 60)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 60, EXACT);
    let text = score(&ps, &o).render("exact");
    for w in [
        "horizontal error",
        "vertical error",
        "time to first track",
        "track drops 0",
        "false tracks 0",
        "identity swaps 0",
        "duplicate tracks 0",
    ] {
        assert!(text.contains(w), "{w} in {text}");
    }
}

// REQ: OA-TRK-422
#[test]
fn the_quoted_parameters_are_the_stated_ones() {
    let p = DEFAULT_PARAMS;
    assert_eq!(
        (p.step_ns, p.scan_ns, p.stale_ns),
        (6 * NS, 12 * NS, 5 * NS)
    );
    assert_eq!((p.drop_scans, p.swap_confirm), (3, 2));
    assert_eq!((p.gate_m, p.gate_alt_ft), (1_852.0, 500.0));
}

// REQ: OA-TRK-422
#[test]
fn a_row_is_advanced_by_its_velocity_to_the_scoring_time() {
    // Rows every 4 s, so at the 6 s scoring times the newest row is 2 s old (a 400 m move).
    let mut p = path(1, 0.0, 0, 120);
    (p.ve, p.vn) = (150.0, 130.0);
    p.vrate_fpm = 600.0;
    let mut o = out();
    follow_with(&mut o, 1, &p, (0, 120, 4), EXACT, true);
    let c = score(&[p], &o);
    // Left at the row it would be 400 m out; what remains is the plane's meridian convergence.
    assert!(c.horizontal_m.p99 < 2.0, "{c:?}");
    // 600 fpm is 10 ft/s: the 2 s old rows are 20 ft low until advanced by their rate.
    assert!(c.vertical_ft.p99 < 0.5, "{c:?}");
    // Every one of the 21 scoring times is tracked, not just the first.
    assert_eq!((c.tracked, c.horizontal_m.n, c.vertical_ft.n), (1, 21, 21));
}

// REQ: OA-TRK-422
#[test]
fn a_track_is_alive_for_exactly_the_stale_time() {
    // Rows at 0 s and 2 s; scoring times 0 s and 6 s. The newest row is 4 s old at 6 s.
    let p = path(1, 0.0, 0, 6);
    let mut o = out();
    follow_with(&mut o, 1, &p, (0, 2, 2), EXACT, true);
    let params = |stale_s: i64| oa_track::track_score::ScoreParams {
        stale_ns: stale_s * NS,
        ..DEFAULT_PARAMS
    };
    let t = truth_of(&[p]);
    assert_eq!(score_tracks(&t, &o, &params(4)).horizontal_m.n, 2);
    assert_eq!(score_tracks(&t, &o, &params(3)).horizontal_m.n, 1);
}

// REQ: OA-TRK-422
#[test]
fn a_track_that_lives_between_two_scoring_times_is_unsampled_and_not_false() {
    let p = path(1, 0.0, 0, 18);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 18, EXACT);
    follow(&mut o, 5, &p, 0, 18, (0.0, 10.0, 0.0));
    follow(&mut o, 9, &p, 7, 9, (0.0, 60_000.0, 0.0));
    let params = oa_track::track_score::ScoreParams {
        stale_ns: 2 * NS,
        ..DEFAULT_PARAMS
    };
    let c = score_tracks(&truth_of(&[p]), &o, &params);
    assert_eq!((c.tracks, c.unsampled_tracks, c.false_tracks), (3, 1, 0));
}

// REQ: OA-TRK-422
#[test]
fn a_row_without_an_altitude_claims_by_position_alone() {
    let p = path(1, 0.0, 0, 120);
    let mut o = out();
    // The row's altitude flag is clear: its altitude value (9,000 ft off) is not read, so the
    // vertical gate does not apply.
    follow_with(&mut o, 1, &p, (0, 120, 1), (0.0, 0.0, 9_000.0), false);
    let c = score(&[p], &o);
    assert_eq!((c.tracked, c.false_tracks, c.horizontal_m.n), (1, 0, 21));
    assert_eq!(c.vertical_ft.n, 0);
}

// REQ: OA-TRK-422
#[test]
fn a_truth_without_an_altitude_claims_by_position_alone() {
    let p = path(1, 0.0, 0, 60);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 60, (0.0, 0.0, 9_000.0));
    let mut t = truth_of(&[p]);
    for x in &mut t {
        x.alt_ft = f64::NAN;
    }
    let c = score_tracks(&t, &o, &DEFAULT_PARAMS);
    assert_eq!((c.tracked, c.vertical_ft.n), (1, 0));
}

// REQ: OA-TRK-422
#[test]
fn a_track_lost_before_a_hole_in_the_truth_is_one_drop_counted_at_the_hole() {
    // The truth flies 0..96 s and 204..300 s. The track is last tracked at 60 s (the row's
    // staleness leaves 60 s alone as the last tracked time), exactly the 36 s limit short of 96.
    let halves = [path(1, 0.0, 0, 96), path(1, 0.0, 204, 300)];
    let p = path(1, 0.0, 0, 300);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 60, EXACT);
    follow(&mut o, 1, &p, 204, 300, EXACT);
    let at_limit = score_tracks(&truth_of(&halves), &o, &DEFAULT_PARAMS);
    assert_eq!(at_limit.drops, 0, "{at_limit:?}");
    // One scoring time earlier is over the limit.
    let mut o = out();
    follow(&mut o, 1, &p, 0, 54, EXACT);
    follow(&mut o, 1, &p, 204, 300, EXACT);
    let over = score_tracks(&truth_of(&halves), &o, &DEFAULT_PARAMS);
    assert_eq!(over.drops, 1, "{over:?}");
}

// REQ: OA-TRK-422
#[test]
fn a_track_lost_at_the_limit_before_the_truth_ends_is_not_a_drop_one_step_later_it_is() {
    let p = path(1, 0.0, 0, 96);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 60, EXACT);
    assert_eq!(score(&[p], &o).drops, 0);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 54, EXACT);
    assert_eq!(score(&[p], &o).drops, 1);
}

// REQ: OA-TRK-422
#[test]
fn duplicates_count_once_per_aircraft_at_their_peak() {
    let ps = [
        path(1, 0.0, 0, 120),
        path(2, 20_000.0, 0, 120),
        path(3, 40_000.0, 0, 120),
    ];
    let mut o = out();
    for p in &ps {
        follow(&mut o, p.id, p, 0, 120, EXACT);
    }
    // Aircraft 1 has two duplicates at once; the second one is there for part of the flight.
    follow(&mut o, 11, &ps[0], 0, 120, (0.0, 200.0, 0.0));
    follow(&mut o, 12, &ps[0], 30, 90, (0.0, 400.0, 0.0));
    let c = score(&ps, &o);
    assert_eq!(
        (c.duplicate_tracks, c.aircraft_with_duplicate, c.tracked),
        (2, 1, 3)
    );
    assert!((c.duplicates_per_aircraft - 2.0 / 3.0).abs() < 1e-12);
    // No aircraft tracked: no ratio.
    assert_eq!(score(&ps, &out()).duplicates_per_aircraft, 0.0);
}

// REQ: OA-TRK-422
#[test]
fn a_track_claims_only_the_nearest_of_two_aircraft_at_one_time() {
    // Two aircraft side by side 1 km apart; the one track follows aircraft 1.
    let ps = [path(1, 0.0, 0, 120), path(2, 1_000.0, 0, 120)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    let c = score(&ps, &o);
    assert_eq!((c.tracked, c.never_tracked, c.horizontal_m.n), (1, 1, 21));
    assert_eq!((c.swaps, c.false_tracks, c.duplicate_tracks), (0, 0, 0));
}

// REQ: OA-TRK-422
#[test]
fn equal_distances_go_to_the_lower_aircraft_id() {
    // Two aircraft at one place, 100 ft apart in altitude; the track is level with one of them.
    // The track's error against the claimed aircraft shows which one it was.
    let altitude_error = |low_id: u32, high_id: u32| {
        let mut a = path(low_id, 0.0, 0, 60);
        let mut b = path(high_id, 0.0, 0, 60);
        a.alt_ft = 30_000.0;
        b.alt_ft = 30_100.0;
        let mut o = out();
        follow(&mut o, 1, &a, 0, 60, EXACT);
        score(&[b, a], &o).vertical_ft
    };
    // The lower id is the level one: no error. The lower id is the other: 100 ft.
    assert_eq!(altitude_error(3, 7).p99, 0.0);
    assert_eq!(altitude_error(7, 3).p99, 100.0);
}

// REQ: OA-TRK-422
#[test]
fn the_gates_include_their_own_value() {
    let p = path(1, 0.0, 0, 0);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 1, (0.0, 1_000.0, 500.0));
    let t = truth_of(&[p]);
    let base = score_tracks(&t, &o, &DEFAULT_PARAMS);
    assert_eq!((base.tracked, base.vertical_ft.p99), (1, 500.0));
    let d = base.horizontal_m.p99;
    // The gate at the exact distance and altitude still claims; a hair under does not.
    let at = |gate_m: f64, gate_alt_ft: f64| {
        let params = oa_track::track_score::ScoreParams {
            gate_m,
            gate_alt_ft,
            ..DEFAULT_PARAMS
        };
        score_tracks(&t, &o, &params).tracked
    };
    assert_eq!(at(d, 500.0), 1);
    assert_eq!(at(d * (1.0 - 1e-9), 500.0), 0);
    assert_eq!(at(d, 499.0), 0);
}

// ESASSP block (OA-TRK-422). Scoring step 6 s, so the expected update period is 6 s.

/// Sets the Mode A code of every row of `key` to `code(t_s)`.
fn set_ident(o: &mut TrackOutput, key: u32, code: impl Fn(i64) -> u16) {
    for r in 0..o.addr.len() {
        if o.addr[r] == key {
            o.ident[r] = code((o.t_ns[r] - T0) / NS);
        }
    }
}

fn ident(id: u32, t_s: i64, mode_a: u16, addr: u32) -> TruthIdent {
    TruthIdent {
        id,
        t_ns: T0 + t_s * NS,
        mode_a,
        addr,
    }
}

fn score_id(paths: &[Path], idents: &[TruthIdent], out: &TrackOutput) -> Scorecard {
    score_tracks_ident(&truth_of(paths), idents, out, &DEFAULT_PARAMS)
}

/// Rows every 6 s, so each is the update of its scoring time, except the times in `skip_s`.
fn follow_updates(o: &mut TrackOutput, key: u32, p: &Path, skip_s: &[i64]) {
    for t in (p.from_s..=p.to_s).step_by(6) {
        if !skip_s.contains(&t) {
            follow_with(o, key, p, (t, t, 6), EXACT, true);
        }
    }
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

// REQ: OA-TRK-424
#[test]
fn esassp_position_rms_is_per_flight_and_counted_against_each_limit() {
    // Three parallel flights tracked 100, 250 and 400 m east of the truth at every scoring time:
    // per-flight RMS 100, 250, 400 m. At most 300 m: 2 of 3; 500 m: 3 of 3; 210 m: 1 of 3;
    // 350 m: 2 of 3. Nearest rank over three: p50 = 2nd = 250, p95 = 3rd = 400.
    let ps = [
        path(1, 0.0, 0, 60),
        path(2, 20_000.0, 0, 60),
        path(3, 40_000.0, 0, 60),
    ];
    let mut o = out();
    for (k, de) in [(1u32, 100.0), (2, 250.0), (3, 400.0)] {
        follow(&mut o, k, &ps[k as usize - 1], 0, 60, (de, 0.0, 0.0));
    }
    let e = score(&ps, &o).esassp;
    assert_eq!(e.rms_flights, 3);
    assert!(near(e.rms_p50, 250.0) && near(e.rms_p95, 400.0) && near(e.rms_max, 400.0));
    assert_eq!(e.rms_within, [2.0 / 3.0, 1.0, 1.0 / 3.0, 2.0 / 3.0]);
    let text = score(&ps, &o).render("rms");
    assert!(
        text.contains("within 300 m (3 NM, limit all flights): 66.7% FAIL"),
        "{text}"
    );
    assert!(
        text.contains("within 500 m (5 NM, limit all flights): 100.0% PASS"),
        "{text}"
    );
}

// REQ: OA-TRK-424
#[test]
fn esassp_probability_of_update_and_long_gaps() {
    // Flight A: truth 0..=120 every 6 s (21 periods), updates at every period but 60 and 66:
    // 19/21 updated; 18 positions follow another, the longest gap 18 s = 3 periods, not over 3.
    // Flight B: updates missing at 60, 66, 72: 18/21 updated; 17 positions with a predecessor, and
    // the one at 78 follows 54, 24 s = 4 periods: 1 long gap. Flight C: complete, 21/21.
    let ps = [
        path(1, 0.0, 0, 120),
        path(2, 20_000.0, 0, 120),
        path(3, 40_000.0, 0, 120),
    ];
    let mut o = out();
    follow_updates(&mut o, 1, &ps[0], &[60, 66]);
    follow_updates(&mut o, 2, &ps[1], &[60, 66, 72]);
    follow_updates(&mut o, 3, &ps[2], &[]);
    let e = score(&ps, &o).esassp;
    assert_eq!(e.period_s, 6.0);
    assert_eq!(e.pu_flights, 3);
    assert!((e.pu_min - 18.0 / 21.0).abs() < 1e-12);
    assert!((e.pu_meeting - 1.0 / 3.0).abs() < 1e-12);
    // Positions with a predecessor: A 18, B 17, C 20.
    assert_eq!((e.gap_positions, e.gap_long), (55, 1));
    let text = score(&ps, &o).render("pu");
    assert!(
        text.contains("1 of 55 positions follow a gap over 3 periods = 1.818% (limit 0.5%) FAIL"),
        "{text}"
    );
    assert!(
        text.contains("33.3% of flights at or above 97% (limit all flights) FAIL"),
        "{text}"
    );
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_complete_flight_passes_update_and_gaps() {
    let ps = [path(1, 0.0, 0, 120)];
    let mut o = out();
    follow_updates(&mut o, 1, &ps[0], &[]);
    let e = score(&ps, &o).esassp;
    assert_eq!((e.pu_min, e.pu_meeting), (1.0, 1.0));
    assert_eq!((e.gap_positions, e.gap_long), (20, 0));
    let text = score(&ps, &o).render("ok");
    assert!(text.contains("0.000% (limit 0.5%) PASS"), "{text}");
    assert!(
        text.contains("identity change delay (R13): none observed"),
        "{text}"
    );
    assert!(text.contains("incorrect identity: not measured"), "{text}");
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_hole_in_the_truth_is_not_a_gap() {
    // Truth 0..=30 and 120..=150: the track follows both stretches. No position follows the
    // hole, so no long gap.
    let a = path(1, 0.0, 0, 30);
    let b = Path {
        from_s: 120,
        to_s: 150,
        ..a
    };
    let mut truth = truth_of(&[a]);
    truth.extend(truth_of(&[b]));
    let mut o = out();
    follow_updates(&mut o, 1, &a, &[]);
    follow_updates(&mut o, 1, &b, &[]);
    let c = score_tracks(&truth, &o, &DEFAULT_PARAMS);
    assert_eq!((c.esassp.gap_positions, c.esassp.gap_long), (10, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_false_tracks_are_split_near_and_away_and_rated_per_hour() {
    // One flight for exactly one hour, tracked exactly. Four extra tracks alive 0..=60 and never
    // within the claim gate of it: 5 km off (2.7 NM, near at 3 NM and 5 NM), 14 km off (7.6 NM,
    // near at 3 NM only), 30 km off (16 NM, away), and one 5 km off with two reports (short).
    let ps = [path(1, 0.0, 0, 3600)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 3600, EXACT);
    follow(&mut o, 100, &ps[0], 0, 60, (0.0, 5_000.0, 0.0));
    follow(&mut o, 101, &ps[0], 0, 60, (0.0, 14_000.0, 0.0));
    follow(&mut o, 102, &ps[0], 0, 60, (0.0, 30_000.0, 0.0));
    follow_with(&mut o, 103, &ps[0], (0, 6, 6), (0.0, 5_000.0, 0.0), true);
    let c = score(&ps, &o);
    let e = c.esassp;
    assert_eq!(c.false_tracks, 4);
    assert_eq!(e.hours, 1.0);
    assert_eq!(
        (
            e.false_near_3nm,
            e.false_near_5nm,
            e.false_away,
            e.false_short
        ),
        (2, 1, 1, 1)
    );
    let text = c.render("false");
    assert!(
        text.contains("within 9 NM (2.00/h, limit 1/h at 3 NM) FAIL"),
        "{text}"
    );
    assert!(
        text.contains("within 7 NM (1.00/h, limit 2/h at 5 NM) PASS"),
        "{text}"
    );
    assert!(
        text.contains("away from any 1; with fewer reports 1"),
        "{text}"
    );
}

// REQ: OA-TRK-424
#[test]
fn esassp_identity_rate_and_change_delay() {
    // Truth code 0o1234 then 0o4321 from t = 60 s; the track shows the new code from 66 s, so
    // the update at 60 s is wrong (1 of 21 scoring times) and the change delay is 66 - 60 = 6 s.
    let ps = [path(1, 0.0, 0, 120)];
    let ids = [ident(1, 0, 0o1234, 1), ident(1, 60, 0o4321, 1)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    set_ident(&mut o, 1, |t| if t >= 66 { 0o4321 } else { 0o1234 });
    let c = score_id(&ps, &ids, &o);
    let e = c.esassp;
    assert_eq!((e.id_compared, e.id_wrong), (21, 1));
    assert_eq!((e.idchg, e.idchg_unshown), (1, 0));
    assert_eq!((e.idchg_p95, e.idchg_max), (6.0, 6.0));
    let text = c.render("id");
    assert!(
        text.contains("1 of 21 updates = 4.7619% (limit 0.10%) FAIL"),
        "{text}"
    );
    assert!(text.contains("1 changes, 0 never shown, p95 6.0 max 6.0 s (limit 15 s at 3 NM PASS, 24 s at 5 NM PASS)"), "{text}");
    println!("{text}");
}

// REQ: OA-TRK-424
#[test]
fn esassp_identity_change_delay_limits_and_unshown_changes() {
    let ps = [path(1, 0.0, 0, 120)];
    let ids = [ident(1, 0, 0o1234, 1), ident(1, 60, 0o4321, 1)];
    // Shown at 80 s: 20 s, over 15 s and within 24 s.
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    set_ident(&mut o, 1, |t| if t >= 80 { 0o4321 } else { 0o1234 });
    let text = score_id(&ps, &ids, &o).render("slow");
    assert!(
        text.contains("max 20.0 s (limit 15 s at 3 NM FAIL, 24 s at 5 NM PASS)"),
        "{text}"
    );
    // Never shown.
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    set_ident(&mut o, 1, |_| 0o1234);
    let c = score_id(&ps, &ids, &o);
    assert_eq!((c.esassp.idchg, c.esassp.idchg_unshown), (1, 1));
    assert!(c.render("never").contains("1 never shown"));
}

// REQ: OA-TRK-424
#[test]
fn esassp_address_is_compared_only_for_an_aircraft_address_key() {
    let ps = [path(1, 0.0, 0, 60)];
    // A key that is an address, truth address another: every update wrong (11 scoring times).
    let mut o = out();
    follow(&mut o, 7, &ps[0], 0, 60, EXACT);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, 9)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (11, 11));
    // The matching address: compared, none wrong.
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, 7)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (11, 0));
    // A radar handle has no address to compare, and no code here: nothing compared.
    let mut o = out();
    follow(&mut o, RADAR_KEY_BASE + 1, &ps[0], 0, 60, EXACT);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, 9)], &o);
    assert_eq!(c.esassp.id_compared, 0);
    // A radar handle with a wrong code is wrong; a track with no code and a truth code is not.
    set_ident(&mut o, RADAR_KEY_BASE + 1, |_| 0o1111);
    let c = score_id(&ps, &[ident(1, 0, 0o2222, NO_ADDR)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (11, 11));
}

// REQ: OA-TRK-424
#[test]
fn esassp_own_targets_reuse_the_scorecards_swaps_and_duplicates() {
    let ps = [path(1, 0.0, 0, 60)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 60, EXACT);
    let clean = score(&ps, &o);
    let text = clean.render("own");
    assert!(
        text.ends_with(
            "own targets: identity swaps 0 (target 0) PASS, duplicate tracks 0 (target 0) PASS"
        ),
        "{text}"
    );
    follow(&mut o, 2, &ps[0], 0, 60, (30.0, 0.0, 0.0));
    let dup = score(&ps, &o);
    assert_eq!(dup.duplicate_tracks, 1);
    assert!(dup
        .render("dup")
        .ends_with("duplicate tracks 1 (target 0) FAIL"));
}

/// Flights path(1..), each tracked exactly with updates every 6 s except at `skip_s[k]`.
fn tracked_with_skips(skips: &[&[i64]], to_s: i64) -> (Vec<Path>, TrackOutput) {
    let ps: Vec<Path> = (0..skips.len())
        .map(|k| path(k as u32 + 1, 20_000.0 * k as f64, 0, to_s))
        .collect();
    let mut o = out();
    for (k, skip) in skips.iter().enumerate() {
        follow_updates(&mut o, k as u32 + 1, &ps[k], skip);
    }
    (ps, o)
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_gap_of_exactly_three_periods_is_not_long_and_each_longer_one_is() {
    // Truth 0..=120 every 6 s (21 periods) for three flights; the long-gap limit is 3 periods =
    // 18 s. Flight A misses 60 and 66: 18 updated, 54 then 72 is 18 s, not long. B misses 60 to 72:
    // 54 then 78 is 24 s, long. C misses 60 to 78: 54 then 84 is 30 s, long. Positions with a
    // predecessor: A 19 - 1 = 18, B 18 - 1 = 17, C 17 - 1 = 16.
    let (ps, o) = tracked_with_skips(&[&[60, 66], &[60, 66, 72], &[60, 66, 72, 78]], 120);
    let e = score(&ps, &o).esassp;
    assert_eq!((e.gap_positions, e.gap_long), (51, 2));
}

// REQ: OA-TRK-424
#[test]
fn esassp_update_probability_of_exactly_97_percent_meets_the_limit_and_96_does_not() {
    // 100 scoring times (0 to 594 s). Flight A updated at 97 of them: 0.97 meets the limit.
    // Flight B at 96: it does not.
    let (ps, o) = tracked_with_skips(&[&[60, 300, 498], &[60, 300, 498, 534]], 594);
    let e = score(&ps, &o).esassp;
    assert_eq!(e.pu_flights, 2);
    assert!((e.pu_min - 0.96).abs() < 1e-12, "{}", e.pu_min);
    assert_eq!(e.pu_meeting, 0.5);
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_period_with_only_tick_rows_is_not_updated() {
    // One flight, 21 scoring times, a row every second. Rows from 55 s to 72 s are fixed-rate
    // ticks: the periods (54, 60], (60, 66] and (66, 72] have no other row, so 18 of 21 are
    // updated and 78 follows 54, 24 s = 4 periods.
    let ps = [path(1, 0.0, 0, 120)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    for r in 0..o.t_ns.len() {
        if (55..=72).contains(&((o.t_ns[r] - T0) / NS)) {
            o.flags[r] |= O_TICK;
        }
    }
    let e = score(&ps, &o).esassp;
    assert!((e.pu_min - 18.0 / 21.0).abs() < 1e-12, "{}", e.pu_min);
    assert_eq!((e.gap_positions, e.gap_long), (17, 1));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_flight_never_tracked_has_no_position_rms_but_counts_for_update() {
    let ps = [path(1, 0.0, 0, 60), path(2, 20_000.0, 0, 60)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 60, (100.0, 0.0, 0.0));
    let e = score(&ps, &o).esassp;
    assert_eq!(e.rms_flights, 1);
    assert!(near(e.rms_p50, 100.0) && near(e.rms_max, 100.0));
    assert_eq!(e.pu_flights, 2);
    assert_eq!(e.pu_min, 0.0);
}

// REQ: OA-TRK-424
#[test]
fn esassp_false_tracks_use_the_true_distance_east_and_north_and_three_reports_are_enough() {
    // One flight, tracked exactly. False tracks that never claim it, at fixed offsets from it:
    // 12 km east and 9 km north is 15 km (8.1 NM: within 9 NM, not within 7 NM); 5 km and 6 km
    // east (2.7 and 3.2 NM: both); 5 km east with three reports (counted, not short); 5 km east
    // with two reports (short); 30 km north (away).
    let ps = [path(1, 0.0, 0, 60)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 60, EXACT);
    follow(&mut o, 100, &ps[0], 0, 60, (12_000.0, 9_000.0, 0.0));
    follow(&mut o, 101, &ps[0], 0, 60, (5_000.0, 0.0, 0.0));
    follow(&mut o, 102, &ps[0], 0, 60, (6_000.0, 0.0, 0.0));
    follow_with(&mut o, 103, &ps[0], (0, 12, 6), (5_000.0, 0.0, 0.0), true);
    follow_with(&mut o, 104, &ps[0], (0, 6, 6), (5_000.0, 0.0, 0.0), true);
    follow(&mut o, 105, &ps[0], 0, 60, (0.0, 30_000.0, 0.0));
    let c = score(&ps, &o);
    assert_eq!(c.false_tracks, 6);
    let e = c.esassp;
    assert_eq!(
        (
            e.false_near_3nm,
            e.false_near_5nm,
            e.false_away,
            e.false_short
        ),
        (4, 3, 1, 1)
    );
}

// REQ: OA-TRK-424
#[test]
fn esassp_identity_code_is_compared_only_when_track_and_truth_both_have_one() {
    let ps = [path(1, 0.0, 0, 60)];
    // The track shows a code, the truth has none.
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 60, EXACT);
    set_ident(&mut o, 1, |_| 0o1111);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, NO_ADDR)], &o);
    assert_eq!(c.esassp.id_compared, 0);
    // The truth has a code, the track none.
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 60, EXACT);
    let c = score_id(&ps, &[ident(1, 0, 0o2222, NO_ADDR)], &o);
    assert_eq!(c.esassp.id_compared, 0);
}

// REQ: OA-TRK-424
#[test]
fn esassp_the_first_radar_handle_key_has_no_address_and_the_key_below_it_has() {
    let ps = [path(1, 0.0, 0, 60)];
    let mut o = out();
    follow(&mut o, RADAR_KEY_BASE, &ps[0], 0, 60, EXACT);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, 9)], &o);
    assert_eq!(c.esassp.id_compared, 0);
    let key = RADAR_KEY_BASE - 1;
    let mut o = out();
    follow(&mut o, key, &ps[0], 0, 60, EXACT);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, key)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (11, 0));
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, 9)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (11, 11));
}

// REQ: OA-TRK-424
#[test]
fn esassp_an_identity_sample_without_a_code_or_with_the_same_code_is_no_change() {
    // Truth codes 1111, none, 2222, 2222: no pair is a change (a code appearing from none, or
    // vanishing, or repeating).
    let ps = [path(1, 0.0, 0, 120)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    let ids = [
        ident(1, 0, 0o1111, NO_ADDR),
        ident(1, 30, NO_IDENT, NO_ADDR),
        ident(1, 60, 0o2222, NO_ADDR),
        ident(1, 90, 0o2222, NO_ADDR),
    ];
    let c = score_id(&ps, &ids, &o);
    assert_eq!((c.esassp.idchg, c.esassp.idchg_unshown), (0, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_code_shown_only_from_the_next_change_on_does_not_answer_the_earlier_change() {
    // Truth 1111, 2222 from 60 s, 3333 from 120 s. The track shows 2222 only from 120 s (the time
    // of the next change) and 3333 from 132 s. The first change was never shown in its own span
    // [60, 120); the second is shown at 132 s, 12 s late.
    let ps = [path(1, 0.0, 0, 150)];
    let ids = [
        ident(1, 0, 0o1111, NO_ADDR),
        ident(1, 60, 0o2222, NO_ADDR),
        ident(1, 120, 0o3333, NO_ADDR),
    ];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 150, EXACT);
    set_ident(&mut o, 1, |t| match t {
        ..=119 => 0o1111,
        120..=131 => 0o2222,
        _ => 0o3333,
    });
    let e = score_id(&ps, &ids, &o).esassp;
    assert_eq!((e.idchg, e.idchg_unshown), (2, 1));
    assert_eq!((e.idchg_p95, e.idchg_max), (12.0, 12.0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_the_delay_counts_from_the_change_and_ignores_rows_before_it() {
    // Truth 1111, then 2222 from 60 s. The track already shows 2222 from 54 s: the first row at
    // or after the change shows it, so the delay is 0, not minus 6 and not 1.
    let ps = [path(1, 0.0, 0, 120)];
    let ids = [ident(1, 0, 0o1111, NO_ADDR), ident(1, 60, 0o2222, NO_ADDR)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    set_ident(&mut o, 1, |t| if t >= 54 { 0o2222 } else { 0o1111 });
    let e = score_id(&ps, &ids, &o).esassp;
    assert_eq!((e.idchg, e.idchg_unshown), (1, 0));
    assert_eq!((e.idchg_p95, e.idchg_max), (0.0, 0.0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_zero_span_has_an_infinite_rate_and_a_rate_is_per_hour() {
    let text = Esassp::default().render(0, 0);
    assert!(
        text.contains("0 within 9 NM (inf/h, limit 1/h at 3 NM) PASS, 0 within 7 NM (inf/h, limit 2/h at 5 NM) PASS"),
        "{text}"
    );
    let e = Esassp {
        false_near_3nm: 1,
        false_near_5nm: 1,
        ..Esassp::default()
    };
    let text = e.render(0, 0);
    assert!(
        text.contains("1 within 9 NM (inf/h, limit 1/h at 3 NM) FAIL, 1 within 7 NM (inf/h, limit 2/h at 5 NM) FAIL"),
        "{text}"
    );
    // Half an hour: 3 in 0.5 h is 6/h, 1 is 2/h, the limit itself.
    let e = Esassp {
        hours: 0.5,
        false_near_3nm: 3,
        false_near_5nm: 1,
        ..Esassp::default()
    };
    let text = e.render(0, 0);
    assert!(
        text.contains("3 within 9 NM (6.00/h, limit 1/h at 3 NM) FAIL, 1 within 7 NM (2.00/h, limit 2/h at 5 NM) PASS"),
        "{text}"
    );
    // One hour: 1 is 1/h, the 3 NM limit itself; 3 is over the 5 NM limit.
    let e = Esassp {
        hours: 1.0,
        false_near_3nm: 1,
        false_near_5nm: 3,
        ..Esassp::default()
    };
    let text = e.render(0, 0);
    assert!(
        text.contains("1 within 9 NM (1.00/h, limit 1/h at 3 NM) PASS, 3 within 7 NM (3.00/h, limit 2/h at 5 NM) FAIL"),
        "{text}"
    );
}

// REQ: OA-TRK-424
#[test]
fn esassp_identity_delay_verdicts_need_every_change_shown_and_the_max_within_the_limit() {
    let verdicts = |unshown: u64, max: f64| {
        let e = Esassp {
            idchg: 2,
            idchg_unshown: unshown,
            idchg_max: max,
            ..Esassp::default()
        };
        e.render(0, 0)
    };
    for (unshown, max, want) in [
        (1, 10.0, "(limit 15 s at 3 NM FAIL, 24 s at 5 NM FAIL)"),
        (0, 15.0, "(limit 15 s at 3 NM PASS, 24 s at 5 NM PASS)"),
        (0, 15.5, "(limit 15 s at 3 NM FAIL, 24 s at 5 NM PASS)"),
        (0, 24.0, "(limit 15 s at 3 NM FAIL, 24 s at 5 NM PASS)"),
        (0, 24.5, "(limit 15 s at 3 NM FAIL, 24 s at 5 NM FAIL)"),
    ] {
        let text = verdicts(unshown, max);
        assert!(text.contains(want), "{unshown} {max}: {text}");
    }
}
