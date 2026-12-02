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
use oa_track::track_score::{percentiles, score_tracks, Scorecard, TruthPoint, DEFAULT_PARAMS};
use oa_track::{output_new, output_push, OutRow, TrackOutput, NO_IDENT, NO_IDENT_NS, O_HAS_ALT};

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
