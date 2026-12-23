//! Known-answer tests of the track scorer (`oa_track_score::track_score`) on planted scenes: straight
//! flights in a plane about (40 N, 100 W), truth every 6 s and track rows every second, built
//! from the truth plus a stated defect. No real data.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_geo::aeqd::{frame_new, unproject, Frame};
use oa_track::{
    output_new, output_push, OutRow, TrackOutput, NO_ADDR, NO_IDENT, NO_IDENT_NS, O_HAS_ALT,
    O_TICK, RADAR_KEY_BASE,
};
use oa_track_score::esassp::{Detection, Esassp, TruthIdent};
use oa_track_score::track_score::{
    percentiles, score_tracks, score_tracks_cover, score_tracks_ident, ScoreParams, Scorecard,
    TruthPoint, DEFAULT_PARAMS,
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
    let params = |stale_s: i64| oa_track_score::track_score::ScoreParams {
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
    let params = oa_track_score::track_score::ScoreParams {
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
        let params = oa_track_score::track_score::ScoreParams {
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
    // R2 at 5 NM (MI 6 s, portions centred on the first report at 0 s, so [3, 9) to [111, 117):
    // 19 portions, Eq. 2 as under 100): A misses 2 (0.98), B misses 3 (0.97), C none (1.0).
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
    let v = e.pu[0];
    assert_eq!((v.flights, v.short_flights, v.nt, v.nr), (3, 3, 57, 52));
    assert!((v.pu_min - 0.97).abs() < 1e-12);
    assert_eq!(v.meeting, 1.0);
    // Positions with a predecessor: A 18, B 17, C 20.
    assert_eq!((e.gap_positions, e.gap_long), (55, 1));
    let text = score(&ps, &o).render("pu");
    assert!(
        text.contains("1 of 55 positions follow a gap over 3 periods = 1.818% (limit 0.5%) FAIL"),
        "{text}"
    );
    assert!(
        text.contains("lowest 97.00%, 100.0% of flights at or above 97% (limit all flights) PASS"),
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
    assert_eq!((e.pu[0].pu_min, e.pu[0].meeting), (1.0, 1.0));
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
    // Truth 0 to 606 s: 100 portions of 6 s centred on the first report (Eq. 1, ratio). Flight A
    // misses 3 (97 of 100 = 0.97, meets); flight B misses 4 (0.96, does not).
    let (ps, o) = tracked_with_skips(&[&[60, 300, 498], &[60, 300, 498, 534]], 606);
    let v = score(&ps, &o).esassp.pu[0];
    assert_eq!((v.flights, v.short_flights, v.nt, v.nr), (2, 0, 200, 193));
    assert!((v.pu_min - 0.96).abs() < 1e-12, "{}", v.pu_min);
    assert_eq!(v.meeting, 0.5);
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_period_with_only_tick_rows_is_not_updated() {
    // One flight, 21 scoring times, a row every second. Rows from 55 s to 72 s are fixed-rate
    // ticks: the periods (54, 60], (60, 66] and (66, 72] have no other row, so 78 follows 54,
    // 24 s = 4 periods. Of the 19 portions only [57, 63) and [63, 69) hold ticks alone.
    let ps = [path(1, 0.0, 0, 120)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    for r in 0..o.t_ns.len() {
        if (55..=72).contains(&((o.t_ns[r] - T0) / NS)) {
            o.flags[r] |= O_TICK;
        }
    }
    let e = score(&ps, &o).esassp;
    assert_eq!((e.pu[0].nt, e.pu[0].nr), (19, 17));
    assert!((e.pu[0].pu_min - 0.98).abs() < 1e-12, "{}", e.pu[0].pu_min);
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
    // Flight 2 has 9 portions and no report: Eq. 2 gives 1 - 9/100.
    assert_eq!(e.pu[0].flights, 2);
    assert!((e.pu[0].pu_min - 0.91).abs() < 1e-12, "{}", e.pu[0].pu_min);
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

// R2 as the MI method of ESASSP Ed 1.3 Vol 1 section 4.2.2.1.1 (OA-TRK-424).

fn det(id: u32, t_s: f64, period_ns: i64) -> Detection {
    Detection {
        id,
        t_ns: T0 + (t_s * NS as f64) as i64,
        period_ns,
    }
}

fn dets_every(id: u32, from_s: i64, to_s: i64, every_s: usize, period_ns: i64) -> Vec<Detection> {
    (from_s..=to_s)
        .step_by(every_s)
        .map(|t| det(id, t as f64, period_ns))
        .collect()
}

// REQ: OA-TRK-424
#[test]
fn esassp_update_probability_uses_equation_2_under_100_portions_and_the_ratio_from_100() {
    // Truth 0 to 600 s: 99 portions. Flight A misses 3: Eq. 2 gives 1 - 3/100 = 0.97 (the ratio
    // 96/99 = 0.9697 would fail). Flight B misses 4: 0.96. Truth 0 to 606 s is 100 portions: the
    // ratio, 97/100 meets and 96/100 does not.
    let (ps, o) = tracked_with_skips(&[&[60, 300, 498], &[60, 300, 498, 534]], 600);
    let v = score(&ps, &o).esassp.pu[0];
    assert_eq!((v.nt, v.nr, v.short_flights, v.flights), (198, 191, 2, 2));
    assert!((v.pu_min - 0.96).abs() < 1e-12 && v.meeting == 0.5);
    let (ps, o) = tracked_with_skips(&[&[60, 300, 498], &[60, 300, 498, 534]], 606);
    let v = score(&ps, &o).esassp.pu[0];
    assert_eq!((v.nt, v.short_flights), (200, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_flight_without_a_portion_is_not_counted_and_eq_2_is_not_below_zero() {
    // One truth point: no portion fits. 15 truth points tracked by nothing: 13 portions, all missed.
    let ps = [path(1, 0.0, 0, 0)];
    let v = score(&ps, &out()).esassp.pu[0];
    assert_eq!((v.flights, v.nt, v.pu_min), (0, 0, 0.0));
    let ps = [path(1, 0.0, 0, 84)];
    let v = score(&ps, &out()).esassp.pu[0];
    assert_eq!((v.flights, v.nt, v.nr), (1, 13, 0));
    assert!((v.pu_min - 0.87).abs() < 1e-12 && v.meeting == 0.0);
}

// REQ: OA-TRK-424
#[test]
fn esassp_portions_are_centred_on_the_first_report_and_a_boundary_report_starts_a_portion() {
    // Truth 0 to 60 s, first report at 0 s: portions [3, 9) to [57, 63)... the last whole one is
    // [51, 57), so 9 portions. Reports at 0 (outside every portion), 3 (starts [3, 9)), 9 (starts
    // [9, 15)): 2 portions updated. A report at 2.999 s would be in none, one at 3 s is in.
    let p = path(1, 0.0, 0, 60);
    let mut o = out();
    for t in [0, 3, 9] {
        follow_with(&mut o, 1, &p, (t, t, 1), EXACT, true);
    }
    let v = score(&[p], &o).esassp.pu[0];
    assert_eq!((v.nt, v.nr), (9, 2));
    // Reports every 6 s from 2 s centre the portions on 2 s: [5, 11), [11, 17), ...: all 9.
    let mut o = out();
    follow_with(&mut o, 1, &p, (2, 62, 6), EXACT, true);
    let v = score(&[p], &o).esassp.pu[0];
    assert_eq!((v.nt, v.nr), (9, 9));
}

// REQ: OA-TRK-424
#[test]
fn esassp_the_two_services_have_their_own_measurement_interval() {
    // Truth 0 to 120 s, a report every 6 s. 5 NM (MI 6 s): 19 portions, all updated. 3 NM (MI 5 s):
    // centred on 0 s, portions [-2.5 + 5j, 2.5 + 5j) for j = 1 to 23; the reports at 6k fall in
    // 19 distinct ones, so 4 are missed and PU = 0.96 fails.
    let (ps, o) = tracked_with_skips(&[&[]], 120);
    let e = score(&ps, &o).esassp;
    assert_eq!((e.pu[0].mi_s, e.pu[0].nt, e.pu[0].nr), (6.0, 19, 19));
    assert_eq!((e.pu[1].mi_s, e.pu[1].nt, e.pu[1].nr), (5.0, 23, 19));
    assert_eq!((e.pu[0].meeting, e.pu[1].meeting), (1.0, 0.0));
    assert!((e.pu[1].pu_min - 0.96).abs() < 1e-12);
    let text = score(&ps, &o).render("services");
    assert!(text.contains("at 5 NM (MI 6 s"), "{text}");
    assert!(text.contains("at 3 NM (MI 5 s"), "{text}");
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_supernumerary_track_adds_nothing_and_the_track_that_updated_counts() {
    // Track 1 is exact but only coasts (ticks); track 2 is 100 m east and updates every 6 s.
    // Track 1 is the nearest claimant, track 2 the one that updated: every portion is updated.
    let p = path(1, 0.0, 0, 120);
    let mut o = out();
    follow(&mut o, 1, &p, 0, 120, EXACT);
    for f in &mut o.flags {
        *f |= O_TICK;
    }
    follow_updates_off(&mut o, 2, &p, (100.0, 0.0, 0.0));
    let c = score(&[p], &o);
    assert_eq!(c.duplicate_tracks, 1);
    assert_eq!((c.esassp.pu[0].nt, c.esassp.pu[0].nr), (19, 19));
    // Both updating at the same times: each portion is counted once.
    let mut o = out();
    follow_updates(&mut o, 1, &p, &[]);
    follow_updates_off(&mut o, 2, &p, (100.0, 0.0, 0.0));
    let c = score(&[p], &o);
    assert_eq!((c.esassp.pu[0].nt, c.esassp.pu[0].nr), (19, 19));
    // A track beyond the claim gate is no claimant: its updates are not the flight's.
    let mut o = out();
    follow_updates_off(&mut o, 2, &p, (5_000.0, 0.0, 0.0));
    let e = score(&[p], &o).esassp;
    assert_eq!(e.pu[0].nr, 0);
}

fn follow_updates_off(o: &mut TrackOutput, key: u32, p: &Path, d: (f64, f64, f64)) {
    for t in (p.from_s..=p.to_s).step_by(6) {
        follow_with(o, key, p, (t, t, 6), d, true);
    }
}

// REQ: OA-TRK-424
#[test]
fn esassp_coasted_rows_are_not_updates_and_are_printed_apart_for_information() {
    // A row every second, all ticks from 40 s to 90 s: the 7 portions [45, 51) to [81, 87) hold
    // ticks alone.
    let ps = [path(1, 0.0, 0, 120)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 120, EXACT);
    for r in 0..o.t_ns.len() {
        if (40..=90).contains(&((o.t_ns[r] - T0) / NS)) {
            o.flags[r] |= O_TICK;
        }
    }
    let c = score(&ps, &o);
    let v = c.esassp.pu[0];
    assert_eq!((v.nt, v.nr), (19, 12));
    assert_eq!((v.meeting, v.coasted_meeting), (0.0, 1.0));
    let text = c.render("coast");
    assert!(
        text.contains("for information, coasted rows counted as updates: 100.0% of flights"),
        "{text}"
    );
    assert!(text.contains("coasted rows are not updates"), "{text}");
}

// REQ: OA-TRK-424
#[test]
fn esassp_the_first_seconds_of_the_run_are_a_warm_up_not_scored() {
    // Updates every 6 s from 60 s only. Without a warm-up the flight misses the 10 portions before
    // its first report (Eq. 2: 0.91); with 60 s the scoring starts at 60 s and it is complete.
    // At 66 s the point at 60 s is not scored (the warm-up end is included, one second before is
    // not), so the first report is at 66 s and 8 portions remain.
    let p = path(1, 0.0, 0, 120);
    let mut o = out();
    follow_with(&mut o, 1, &p, (60, 120, 6), EXACT, true);
    let at = |warmup_s: i64| {
        let params = ScoreParams {
            warmup_ns: warmup_s * NS,
            ..DEFAULT_PARAMS
        };
        score_tracks(&truth_of(&[p]), &o, &params).esassp
    };
    let e = at(0);
    assert_eq!((e.pu[0].nt, e.pu[0].nr), (19, 10));
    assert!((e.pu[0].pu_min - 0.91).abs() < 1e-12);
    let e = at(60);
    assert_eq!((e.pu[0].nt, e.pu[0].nr, e.pu[0].pu_min), (9, 9, 1.0));
    assert_eq!(e.gap_positions, 10);
    let e = at(66);
    assert_eq!((e.pu[0].nt, e.pu[0].nr), (8, 8));
    assert_eq!(e.gap_positions, 9);
    assert_eq!(at(0).gap_positions, 10);
    // The other metrics read the whole run.
    assert_eq!(at(66).rms_flights, at(0).rms_flights);
}

fn cover_card(ps: &[Path], o: &TrackOutput, d: &[Detection]) -> Esassp {
    score_tracks_cover(&truth_of(ps), &[], d, o, &DEFAULT_PARAMS).esassp
}

// REQ: OA-TRK-424
#[test]
fn esassp_cover_needs_a_radar_with_a_period_of_at_most_the_mi() {
    let ps = [path(1, 0.0, 0, 120)];
    let (_, o) = tracked_with_skips(&[&[]], 120);
    // A radar of exactly 6 s covers the 5 NM service, not the 3 NM one; one hair over 6 s covers
    // neither; exactly 5 s covers both.
    let at = |period_ns: i64| cover_card(&ps, &o, &dets_every(1, 0, 120, 6, period_ns));
    let e = at(6_000_000_000);
    assert_eq!((e.pu[0].nt, e.pu[1].nt), (19, 0));
    assert_eq!(e.pu[1].outside_none, 0);
    assert_eq!(e.pu[1].outside_slower[0], (6_000_000_000, 21));
    let e = at(6_000_000_001);
    assert_eq!((e.pu[0].nt, e.pu[1].nt), (0, 0));
    assert_eq!(e.pu[0].outside_slower[0], (6_000_000_000, 21));
    let e = at(5_000_000_000);
    assert_eq!((e.pu[0].nt, e.pu[1].nt), (19, 23));
    assert_eq!(e.pu[0].outside_slower, [(0, 0); 4]);
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_detection_covers_a_time_within_one_period_of_it_and_not_a_nanosecond_more() {
    let ps = [path(1, 0.0, 0, 12)];
    let (_, o) = tracked_with_skips(&[&[]], 12);
    // One 4 s radar plot at 4 s: the times 0 s and 6 s are 4 s and 2 s away (covered), 12 s is 8 s
    // (not). A second plot at 8 s is exactly 4 s from 12 s: covered; at 7.999999999 s it is not.
    let p4 = 4_000_000_000;
    let e = cover_card(&ps, &o, &[det(1, 4.0, p4)]);
    assert_eq!(e.pu[0].outside_none, 1);
    let e = cover_card(&ps, &o, &[det(1, 8.0, p4)]);
    assert_eq!(e.pu[0].outside_none, 1);
    let e = cover_card(&ps, &o, &[det(1, 4.0, p4), det(1, 8.0, p4)]);
    assert_eq!(e.pu[0].outside_none, 0);
    let late = Detection {
        id: 1,
        t_ns: T0 + 7_999_999_999,
        period_ns: p4,
    };
    let e = cover_card(&ps, &o, &[det(1, 4.0, p4), late]);
    assert_eq!(e.pu[0].outside_none, 1);
}

// REQ: OA-TRK-424
#[test]
fn esassp_points_outside_the_cover_are_listed_with_the_covering_periods_and_the_ceiling_is_given() {
    // Flight 1: 4.6 s radar detections every 6 s over 0 to 120 s, never tracked: ceiling 1.0 but
    // PU 0.81 (19 portions missed). Flight 2: only 12 s detections: outside the cover of both
    // services, covered by a slower radar.
    let ps = [path(1, 0.0, 0, 120), path(2, 20_000.0, 0, 120)];
    let mut d = dets_every(1, 0, 120, 6, 4_600_000_000);
    d.extend(dets_every(2, 0, 120, 12, 12_000_000_000));
    let e = cover_card(&ps, &out(), &d);
    let v = e.pu[0];
    assert_eq!((v.flights, v.nt, v.nr), (1, 19, 0));
    assert!((v.pu_min - 0.81).abs() < 1e-12);
    assert_eq!((v.meeting, v.ceiling_meeting), (0.0, 1.0));
    assert_eq!(v.outside_slower[0], (12_000_000_000, 21));
    assert_eq!((v.outside_none, v.outside_other), (0, 0));
    let text = cover_text(&ps, &d);
    assert!(
        text.contains("outside the MI cover: 21 scoring times"),
        "{text}"
    );
    assert!(text.contains("12.0 s radars 21"), "{text}");
    assert!(
        text.contains("per-flight ceiling (flights that could pass at all): 100.0%"),
        "{text}"
    );
    // Without detections nothing is outside and no ceiling is printed.
    let text = score(&ps, &out()).render("none");
    assert!(
        text.contains("no detections given: every scoring time counts"),
        "{text}"
    );
}

fn cover_text(ps: &[Path], d: &[Detection]) -> String {
    let c = score_tracks_cover(&truth_of(ps), &[], d, &out(), &DEFAULT_PARAMS);
    c.render("cover")
}

// REQ: OA-TRK-424
#[test]
fn esassp_distinct_covering_periods_past_four_are_counted_together() {
    // Five flights of 3 scoring times (0, 6, 12 s), each covered only by a radar of its own
    // period, 7 to 11 s: four periods are listed in time order of the period, the fifth is "other".
    let ps: Vec<Path> = (0..5)
        .map(|k| path(k + 1, 20_000.0 * f64::from(k), 0, 12))
        .collect();
    let mut d = Vec::new();
    for k in 0..5u32 {
        d.extend(dets_every(k + 1, 0, 12, 6, (7 + i64::from(k)) * NS));
    }
    let v = cover_card(&ps, &out(), &d).pu[0];
    assert_eq!(
        v.outside_slower,
        [(7 * NS, 3), (8 * NS, 3), (9 * NS, 3), (10 * NS, 3)]
    );
    assert_eq!((v.outside_other, v.outside_none), (3, 0));
    // Periods within 0.05 s of one another list as one (rounded to 0.1 s).
    let d: Vec<Detection> = [(1u32, 12_040_000_000i64), (2, 11_960_000_000)]
        .iter()
        .flat_map(|&(id, p)| dets_every(id, 0, 12, 6, p))
        .collect();
    let v = cover_card(&ps[..2], &out(), &d).pu[0];
    assert_eq!(v.outside_slower[0], (12 * NS, 6));
    assert_eq!(v.outside_slower[1], (0, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_detection_exactly_30_s_away_covers_and_a_zero_period_covers_nothing() {
    // Scoring times 0, 6 and 12 s. A 30 s radar plot at -18 s covers all three (12 s is exactly
    // 30 s away); one nanosecond earlier it misses 12 s. A plot at 42 s covers 12 s only, and one
    // nanosecond later nothing. A slower radar is listed with its period.
    let ps = [path(1, 0.0, 0, 12)];
    let (_, o) = tracked_with_skips(&[&[]], 12);
    let one = |t_ns: i64, period_ns: i64| {
        let d = Detection {
            id: 1,
            t_ns: T0 + t_ns,
            period_ns,
        };
        cover_card(&ps, &o, &[d]).pu[0]
    };
    let v = one(-18 * NS, 30 * NS);
    assert_eq!((v.outside_slower[0], v.outside_none), ((30 * NS, 3), 0));
    let v = one(42 * NS, 30 * NS);
    assert_eq!((v.outside_slower[0], v.outside_none), ((30 * NS, 1), 2));
    let v = one(-18 * NS - 1, 30 * NS);
    assert_eq!((v.outside_slower[0], v.outside_none), ((30 * NS, 2), 1));
    let v = one(42 * NS + 1, 30 * NS);
    assert_eq!((v.outside_slower, v.outside_none), ([(0, 0); 4], 3));
    // A radar whose period is zero covers nothing, not even its own instant.
    let v = one(6 * NS, 0);
    assert_eq!((v.outside_slower, v.outside_none), ([(0, 0); 4], 3));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_hole_in_the_truth_ends_a_run_of_covered_times() {
    // Truth 0 to 60 s and 120 to 180 s, tracked and covered throughout: 9 portions in the first
    // run, 9 in the second (the 60 s between them are no portions).
    let p = path(1, 0.0, 0, 60);
    let q = Path {
        from_s: 120,
        to_s: 180,
        ..p
    };
    let mut o = out();
    follow_updates(&mut o, 1, &p, &[]);
    follow_updates(&mut o, 1, &q, &[]);
    let mut t = truth_of(&[p]);
    t.extend(truth_of(&[q]));
    let c = score_tracks(&t, &o, &DEFAULT_PARAMS);
    assert_eq!((c.esassp.pu[0].nt, c.esassp.pu[0].nr), (18, 18));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_stretch_with_no_radar_cover_ends_a_run_of_covered_times() {
    // Truth and reports 0 to 120 s. A radar of 4.6 s detects it 30 to 60 s and 90 to 120 s, so the
    // time between is not covered. The portions from the first report inside the cover are
    // [30, 36) to [54, 60) in the first run (5) and [90, 96) to [114, 120) in the second (5); with
    // the radar detecting through, the 15 portions [30, 36) to [114, 120), which include the five
    // from [60, 66) to [84, 90) between the two runs.
    let p = path(1, 0.0, 0, 120);
    let mut o = out();
    follow_with(&mut o, 1, &p, (2, 2, 1), EXACT, true);
    follow_with(&mut o, 1, &p, (33, 117, 6), EXACT, true);
    let mut gap = dets_every(1, 30, 60, 6, 4_600_000_000);
    gap.extend(dets_every(1, 90, 120, 6, 4_600_000_000));
    let e = cover_card(&[p], &o, &gap);
    assert_eq!((e.pu[0].nt, e.pu[0].nr), (10, 10));
    let through = dets_every(1, 30, 120, 6, 4_600_000_000);
    let e = cover_card(&[p], &o, &through);
    assert_eq!((e.pu[0].nt, e.pu[0].nr), (15, 15));
}

// REQ: OA-TRK-424
#[test]
fn esassp_one_portion_is_a_portion() {
    // Truth 0 to 12 s centred on a report at 0 s: exactly [3, 9) fits (and [9, 15) does not).
    let (ps, o) = tracked_with_skips(&[&[]], 12);
    let v = score(&ps, &o).esassp.pu[0];
    assert_eq!((v.nt, v.nr, v.flights), (1, 1, 1));
    // Truth 0 to 8 s: [3, 9) ends one second past the truth: no portion.
    let (ps, o) = tracked_with_skips(&[&[]], 8);
    let v = score(&ps, &o).esassp.pu[0];
    assert_eq!((v.nt, v.flights), (0, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_the_first_report_that_centres_the_portions_is_the_first_inside_the_cover() {
    // Covered only from 30 s (4.6 s radar plots every 6 s from 30 to 120 s). A report at 2 s lies
    // outside the cover; the reports from 33 s every 6 s are the first inside it: portions
    // [30, 36) to [114, 120), 15 of them, each with a report. Centred on the report at 2 s the
    // portions would be 14.
    let p = path(1, 0.0, 0, 120);
    let mut o = out();
    follow_with(&mut o, 1, &p, (2, 2, 1), EXACT, true);
    follow_with(&mut o, 1, &p, (33, 117, 6), EXACT, true);
    let d = dets_every(1, 30, 120, 6, 4_600_000_000);
    let e = cover_card(&[p], &o, &d);
    assert_eq!((e.pu[0].nt, e.pu[0].nr), (15, 15));
}

// REQ: OA-TRK-424
#[test]
fn esassp_outside_periods_listed_are_only_those_with_times_outside() {
    let ps = [path(1, 0.0, 0, 120)];
    let d = dets_every(1, 0, 120, 6, 12 * NS);
    let text = score_tracks_cover(&truth_of(&ps), &[], &d, &out(), &DEFAULT_PARAMS).render("o");
    assert!(
        text.contains("covered only by 12.0 s radars 21, no radar 0"),
        "{text}"
    );
    assert!(!text.contains(" 0.0 s radars"), "{text}");
}

// ESASSP data-item metrics (OA-TRK-444): R5, R6, R7, R10, R11, R14, R16, R17 and R18, each against
// the reference built from the truth samples (crates/oa-track-score/src/core/esassp_data.rs).

fn climbing(vrate_fpm: f64) -> Path {
    Path {
        vrate_fpm,
        ..path(1, 0.0, 0, 120)
    }
}

fn exact_rows(p: &Path, d: (f64, f64, f64)) -> TrackOutput {
    let mut o = out();
    follow(&mut o, 1, p, 0, 120, d);
    o
}

// REQ: OA-TRK-444
#[test]
fn esassp_pressure_altitude_correctness_is_counted_at_200_ft_and_the_last_row_has_no_reference() {
    // 121 rows, one a second; the one at 120 s has no sample after it, so 120 are scored.
    let p = path(1, 0.0, 0, 120);
    let e = score(&[p], &exact_rows(&p, EXACT)).esassp.items;
    assert_eq!((e.alt_valid, e.alt_wrong), (120, 0));
    assert_eq!((e.alt_class[0].n, e.alt_class[1].n), (120, 0));
    assert_eq!(
        (e.alt_class[0].within_200, e.alt_class[0].within_300),
        (120, 120)
    );
    // Exactly 200 ft is correct and within both; 201 ft is wrong, outside 200 and within 300.
    let e = score(&[p], &exact_rows(&p, (0.0, 0.0, 200.0))).esassp.items;
    assert_eq!((e.alt_wrong, e.alt_class[0].within_200), (0, 120));
    let c = score(&[p], &exact_rows(&p, (0.0, 0.0, 201.0)));
    let e = c.esassp.items;
    assert_eq!((e.alt_wrong, e.alt_valid), (120, 120));
    assert_eq!(
        (e.alt_class[0].within_200, e.alt_class[0].within_300),
        (0, 120)
    );
    let text = c.render("alt");
    assert!(text.contains("incorrect pressure altitude (R10): 120 of 120 reports over 200 ft = 100.0000% (limit 0.1%) FAIL"), "{text}");
    assert!(text.contains("pressure altitude error (R11), stable: 120 reports, within 200 ft 0.000% (limit 99.9%) FAIL"), "{text}");
    // 301 ft is outside 300 too.
    let e = score(&[p], &exact_rows(&p, (0.0, 0.0, 301.0))).esassp.items;
    assert_eq!(e.alt_class[0].within_300, 0);
}

// REQ: OA-TRK-444
#[test]
fn esassp_altitude_classes_are_stable_up_to_300_and_climbing_from_200_to_8000_ft_per_min() {
    for (rate, stable, climb) in [
        (0.0, 120, 0),
        (199.0, 120, 0),
        (300.0, 120, 120),
        (1000.0, 0, 120),
        (7000.0, 0, 120),
        (8100.0, 0, 0),
        (-1000.0, 0, 120),
    ] {
        let p = climbing(rate);
        let e = score(&[p], &exact_rows(&p, EXACT)).esassp.items;
        assert_eq!(
            (e.alt_class[0].n, e.alt_class[1].n),
            (stable, climb),
            "rate {rate}"
        );
    }
}

// REQ: OA-TRK-444
#[test]
fn esassp_rate_of_climb_error_is_the_rms_of_the_difference_by_class() {
    // Truth climbs at 1,000 ft/min; the rows say 1,100: RMS 100, climbing class only.
    let p = climbing(1000.0);
    let mut o = exact_rows(&p, EXACT);
    o.vrate_fpm.iter_mut().for_each(|v| *v = 1100.0);
    let c = score(&[p], &o);
    let r = c.esassp.items.rate;
    assert_eq!((r[0].n, r[1].n), (0, 120));
    assert!((r[1].rms - 100.0).abs() < 1e-6, "{}", r[1].rms);
    let text = c.render("rate");
    assert!(text.contains("rate of climb/descent error (R16), climbing or descending: 120 reports, RMS 100.00 ft/min (limit 500 ft/min) PASS"), "{text}");
    assert!(
        text.contains("rate of climb/descent error (R16), stable: not measured"),
        "{text}"
    );
}

// REQ: OA-TRK-444
#[test]
fn esassp_speed_and_track_angle_errors_are_the_rms_of_the_difference_on_straight_flight() {
    // Truth flies east at 200 m/s. Speed 204 on the same heading: speed error 4, angle error 0.
    let p = path(1, 0.0, 0, 120);
    let mut o = exact_rows(&p, EXACT);
    o.vel_east_mps.iter_mut().for_each(|v| *v = 204.0);
    let e = score(&[p], &o).esassp.items;
    assert_eq!((e.speed[0].n, e.speed[1].n), (120, 0));
    assert!((e.speed[0].rms - 4.0).abs() < 1e-6 && e.angle[0].rms < 1e-6);
    // Heading 10 degrees off (80 degrees from north against 90): angle error 10.
    let mut o = exact_rows(&p, EXACT);
    let vn = (200.0 / 80f64.to_radians().tan()) as f32;
    o.vel_north_mps.iter_mut().for_each(|v| *v = vn);
    let e = score(&[p], &o).esassp.items;
    let want = 90.0 - f64::atan2(200.0, f64::from(vn)).to_degrees();
    assert_eq!(e.angle[0].n, 120);
    assert!((e.angle[0].rms - want).abs() < 1e-6 && (want - 10.0).abs() < 1e-3);
    // A track angle 350 degrees from the truth's wraps to 10 degrees.
    let mut o = exact_rows(&p, EXACT);
    let (s, c) = 100f64.to_radians().sin_cos();
    o.vel_east_mps
        .iter_mut()
        .for_each(|v| *v = (200.0 * s) as f32);
    o.vel_north_mps
        .iter_mut()
        .for_each(|v| *v = (200.0 * c) as f32);
    let e = score(&[p], &o).esassp.items;
    assert!((e.angle[0].rms - 10.0).abs() < 1e-3, "{}", e.angle[0].rms);
}

// REQ: OA-TRK-444
#[test]
fn esassp_a_turn_is_a_reference_acceleration_over_1_5_m_per_s_squared() {
    // East at 200 m/s to 60 s, a diagonal step to 66 s, then north at 200 m/s. The steps 60 to 66
    // and 66 to 72 are turns (23.6 and 16.7 m/s^2); the rest is straight.
    let a = path(1, 0.0, 0, 60);
    let b = Path {
        ve: 0.0,
        vn: 200.0,
        e0: 12_600.0,
        n0: 600.0 - 200.0 * 66.0,
        ..path(1, 0.0, 66, 126)
    };
    let mut o = out();
    follow(&mut o, 1, &a, 0, 60, EXACT);
    follow(&mut o, 1, &b, 66, 126, EXACT);
    let e = score(&[a, b], &o).esassp.items;
    // Straight: rows 0 to 59 and 72 to 125; turn: row 60 and rows 66 to 71.
    assert_eq!((e.speed[0].n, e.speed[1].n), (114, 7));
    assert!(e.speed[0].rms < 1e-3, "{}", e.speed[0].rms);
    // Only row 60 differs from its reference (200 against the diagonal step's 141.42).
    let want = (200.0 - 100.0 * f64::sqrt(2.0)) / f64::sqrt(7.0);
    assert!(
        (e.speed[1].rms - want).abs() < 0.01,
        "{} {want}",
        e.speed[1].rms
    );
}

/// Rows of track 1 every 6 s along `p` at the scoring times, each displaced north by `dn[k]`.
fn displaced(p: &Path, dn: &[f64]) -> TrackOutput {
    let mut o = out();
    for (k, d) in dn.iter().enumerate() {
        let t = p.from_s + 6 * k as i64;
        follow_with(&mut o, 1, p, (t, t, 6), (0.0, *d, 0.0), true);
    }
    o
}

// REQ: OA-TRK-444
#[test]
fn esassp_correlated_errors_need_three_consecutive_in_one_direction_above_the_threshold() {
    let p = path(1, 0.0, 0, 120);
    // 21 samples, 700 m to one side: all in a series at 555 m, none at 926 m.
    let c = score(&[p], &displaced(&p, &[700.0; 21]));
    let k = c.esassp.items.corr;
    assert_eq!((k[0].samples, k[0].in_series), (21, 0));
    assert_eq!((k[1].samples, k[1].in_series), (21, 21));
    let text = c.render("corr");
    assert!(text.contains("correlated errors (R5) at 555 m (3 NM): 21 of 21 samples in a series of 3 or more = 100.0000% (limit 0.03%) FAIL"), "{text}");
    // The threshold is exclusive: 556 m counts, 554 m does not.
    let k = score(&[p], &displaced(&p, &[556.0; 21])).esassp.items.corr;
    assert_eq!(k[1].in_series, 21);
    let k = score(&[p], &displaced(&p, &[554.0; 21])).esassp.items.corr;
    assert_eq!(k[1].in_series, 0);
    // Runs of 2, 1, 3, 4 on one side and the other: only the runs of 3 or more count (3 + 4 + 4).
    let sign = [
        1, 1, -1, 1, 1, 1, -1, -1, -1, -1, 1, -1, 1, -1, 1, 1, 1, 1, -1, -1, 1,
    ];
    let dn: Vec<f64> = sign.iter().map(|s| f64::from(*s) * 700.0).collect();
    let k = score(&[p], &displaced(&p, &dn)).esassp.items.corr;
    assert_eq!((k[1].samples, k[1].in_series), (21, 11));
    // An error along the track counts too: 700 m ahead.
    let mut o = out();
    for t in (0..=120).step_by(6) {
        follow_with(&mut o, 1, &p, (t, t, 6), (700.0, 0.0, 0.0), true);
    }
    assert_eq!(score(&[p], &o).esassp.items.corr[1].in_series, 21);
}

/// Aircraft 1 reported at the scoring times and aircraft 2, `dn_m` to the north, `lag_s` earlier.
fn pair(dn_m: f64, lag_s: i64) -> Scorecard {
    let a = path(1, 0.0, 0, 120);
    let b = path(2, dn_m, 0, 120);
    let mut o = out();
    follow_updates(&mut o, 1, &a, &[]);
    for t in (6..=120).step_by(6) {
        follow_with(&mut o, 2, &b, (t - lag_s, t - lag_s, 6), EXACT, true);
    }
    score(&[a, b], &o)
}

// REQ: OA-TRK-444
#[test]
fn esassp_relative_time_of_applicability_is_the_rms_of_the_time_difference_of_close_pairs() {
    // 20 scoring times with both reported, the reports 2 s apart: RMS 2 s, at both services.
    let c = pair(5_000.0, 2);
    let p = c.esassp.items.prox;
    assert_eq!((p[0].n, p[1].n), (20, 20));
    assert!((p[0].rms - 2.0).abs() < 1e-9 && (p[1].rms - 2.0).abs() < 1e-9);
    // The distance of one pair is computed at each of the 20 scoring times.
    assert_eq!(c.esassp.items.prox_pairs, 20);
    let text = c.render("prox");
    assert!(
        text.contains(
            "relative time of applicability (R6) at 3 NM: 20 pairs, RMS 2.000 s (limit 0.3 s) FAIL"
        ),
        "{text}"
    );
    assert!(
        text.contains("pairs examined for R6 (latitude band 0.17 degrees): 20\n"),
        "{text}"
    );
    // 15 km apart is inside the 5 NM service's 18.52 km and outside the 3 NM's 11.11 km.
    let p = pair(15_000.0, 2).esassp.items.prox;
    assert_eq!((p[0].n, p[1].n), (20, 0));
    // 19 km is outside both.
    let p = pair(19_000.0, 2).esassp.items.prox;
    assert_eq!((p[0].n, p[1].n), (0, 0));
    // Half the interval is exclusive: 3 s is not under 3 s (5 NM) nor under 2.5 s (3 NM); 1 s is.
    let p = pair(5_000.0, 3).esassp.items.prox;
    assert_eq!((p[0].n, p[1].n), (0, 0));
    let p = pair(5_000.0, 1).esassp.items.prox;
    assert_eq!((p[0].n, p[1].n), (20, 20));
    assert!((p[0].rms - 1.0).abs() < 1e-9);
    // One aircraft alone has no pair.
    let a = path(1, 0.0, 0, 120);
    let mut o = out();
    follow_updates(&mut o, 1, &a, &[]);
    let alone = score(&[a], &o).esassp;
    assert_eq!((alone.items.prox[0].n, alone.items.prox_pairs), (0, 0));
}

// REQ: OA-TRK-444
#[test]
fn esassp_probability_of_update_with_a_correct_altitude_or_identity_counts_portions() {
    let p = path(1, 0.0, 0, 120);
    let ids = [ident(1, 0, 0o1234, 1)];
    let build = |dalt: f64, code: u16| {
        let mut o = out();
        follow_updates(&mut o, 1, &p, &[]);
        for r in 0..o.addr.len() {
            o.alt_ft[r] += dalt as f32;
        }
        set_ident(&mut o, 1, |_| code);
        score_id(&[p], &ids, &o).esassp
    };
    let good = build(0.0, 0o1234);
    let nr = good.pu[1].nr;
    assert!(nr > 0);
    for k in 0..2 {
        let (a, i) = (good.items.puc_alt[k], good.items.puc_id[k]);
        assert_eq!((a.flights, a.nc, a.nr), (1, good.pu[k].nr, good.pu[k].nr));
        assert_eq!((i.flights, i.nc, i.nr, i.meeting), (1, a.nr, a.nr, 1));
    }
    // A wrong identity and an altitude 250 ft off: no portion holds a correct item.
    let bad = build(250.0, 0o4321);
    let (a, i) = (bad.items.puc_alt[1], bad.items.puc_id[1]);
    assert_eq!((a.nr, a.nc, i.nr, i.nc), (nr, 0, nr, 0));
    assert_eq!(i.meeting, 0);
    // Under 100 portions Eq. 5 applies: 1 - NR / 100.
    assert!((i.pu_min - (1.0 - nr as f64 / 100.0)).abs() < 1e-12);
    let text = score_id(&[p], &ids, &{
        let mut o = out();
        follow_updates(&mut o, 1, &p, &[]);
        o
    })
    .render("puc");
    assert!(text.contains("probability of update of pressure altitude with correct value (R7) at 3 NM: 1 flights, global 100.00%"), "{text}");
    // With no truth identity the identity item cannot be assessed.
    let mut o = out();
    follow_updates(&mut o, 1, &p, &[]);
    let e = score(&[p], &o).esassp.items;
    assert_eq!((e.puc_id[1].flights, e.puc_id[1].nr), (0, 0));
    assert!(score(&[p], &o)
        .render("none")
        .contains("(R14) at 3 NM: not measured"));
}

// REQ: OA-TRK-422
#[test]
fn a_row_whose_altitude_or_rate_is_not_a_number_is_scored_by_what_it_does_have() {
    let p = path(1, 0.0, 0, 120);
    // No finite altitude: the track still claims by position, with no vertical error.
    let mut o = out();
    follow(&mut o, 1, &p, 0, 120, EXACT);
    o.alt_ft.iter_mut().for_each(|a| *a = f32::NAN);
    let c = score(&[p], &o);
    assert_eq!((c.tracked, c.false_tracks, c.vertical_ft.n), (1, 0, 0));
    assert_eq!(c.horizontal_m.n, 21);
    // No finite rate: the row is carried at its altitude, which for a level flight is exact.
    let mut o = out();
    follow_with(&mut o, 1, &p, (0, 120, 4), EXACT, true);
    o.vrate_fpm.iter_mut().for_each(|v| *v = f32::NAN);
    let c = score(&[p], &o);
    assert_eq!((c.tracked, c.vertical_ft.n), (1, 21));
    assert!(c.vertical_ft.p99 < 0.5, "{c:?}");
}

// REQ: OA-TRK-422
#[test]
fn a_scoring_with_no_truth_scores_nothing() {
    let mut o = out();
    follow(&mut o, 1, &path(1, 0.0, 0, 60), 0, 60, EXACT);
    let c = score_tracks(&[], &o, &DEFAULT_PARAMS);
    assert_eq!((c.tracked, c.false_tracks, c.horizontal_m.n), (0, 0, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_an_address_key_is_not_compared_to_a_truth_that_has_no_address() {
    let ps = [path(1, 0.0, 0, 60)];
    let mut o = out();
    follow(&mut o, 7, &ps[0], 0, 60, EXACT);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, NO_ADDR)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (0, 0));
}

// REQ: OA-TRK-424
#[test]
fn esassp_a_code_change_after_the_track_has_ended_is_never_shown() {
    // The track ends at 50 s; the truth code changes at 60 s with no track left to show it.
    let ps = [path(1, 0.0, 0, 120)];
    let ids = [ident(1, 0, 0o1234, 1), ident(1, 60, 0o4321, 1)];
    let mut o = out();
    follow(&mut o, 1, &ps[0], 0, 50, EXACT);
    set_ident(&mut o, 1, |_| 0o1234);
    let e = score_id(&ps, &ids, &o).esassp;
    assert_eq!((e.idchg, e.idchg_unshown), (1, 1));
}

// REQ: OA-TRK-424
#[test]
fn esassp_an_address_key_whose_identity_is_unconfirmed_is_not_compared_by_address() {
    let ps = [path(1, 0.0, 0, 60)];
    let mut o = out();
    follow(&mut o, 7, &ps[0], 0, 60, EXACT);
    o.flags.iter_mut().for_each(|f| *f |= 16);
    let c = score_id(&ps, &[ident(1, 0, NO_IDENT, 9)], &o);
    assert_eq!((c.esassp.id_compared, c.esassp.id_wrong), (0, 0));
}
