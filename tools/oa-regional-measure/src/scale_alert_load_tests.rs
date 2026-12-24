//! Exact-value tests of the alert load and alarm measure (OA-REG-103).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::scale_alert_load::*;
use crate::surveillance::ObservedTrack;
use oa_ca::Alert;

const S: i64 = 1_000_000_000;

/// An alert of the pair (`a`, `b`) from `start_s` to `end_s` with `ttl` seconds to loss.
fn alert(a: u32, b: u32, start_s: i64, end_s: i64, ttl: f32) -> Alert {
    Alert {
        addr_a: a,
        addr_b: b,
        start_ns: start_s * S,
        end_ns: end_s * S,
        peak_ns: start_s * S,
        ttl_first_s: ttl,
        ttl_peak_s: ttl,
        h_now_peak_m: 0.0,
        h_miss_peak_m: 0.0,
        min_h_miss_m: 0.0,
        min_v_miss_ft: 0.0,
        h_eff_m: 0.0,
        v_eff_ft: 0.0,
        alt_ft: 0.0,
        lat_e7: 0,
        lon_e7: 0,
        ticks_conflict: 1,
        ticks_current: 0,
        ticks_unevaluated: 0,
        flags: 0,
        ground_either: 0,
        later_ds: 0,
        area_shown: 0,
    }
}

/// A track at `lat_e7` moving north or south at `north_mps`.
fn track(address: u32, lat_e7: i32, north_mps: i32) -> ObservedTrack {
    ObservedTrack {
        state_ns: 0,
        newest_source_ns: 0,
        address,
        lat_e7,
        lon_e7: 0,
        altitude_ft: 30_000,
        vertical_rate_fpm: 0,
        east_mmps: 0,
        north_mmps: north_mps * 1000,
        r95_mm: 100_000,
    }
}

fn line<'a>(report: &'a str, start: &str) -> &'a str {
    report
        .lines()
        .find(|l| l.starts_with(start))
        .unwrap_or_else(|| panic!("no line {start}: {report}"))
}

// REQ: OA-REG-103
#[test]
fn the_most_open_alerts_in_a_frame_and_the_histogram_are_counted() {
    let mut load = AlertLoad::new();
    let mut open: Vec<Alert> = Vec::new();
    for (t, n) in [(0i64, 0usize), (1, 3), (2, 10), (3, 10), (4, 0)] {
        open.clear();
        open.extend((0..n as u32).map(|i| alert(100 + i, 200 + i, 0, t, 20.0)));
        load.frame(t * S, &open, &[], &[]);
    }
    let report = load.report();
    assert!(report.contains("frames 5 "), "{report}");
    assert!(report.contains("with an alert open 3 (60.0 %)"), "{report}");
    assert!(report.contains("mean 4.600, most 10"), "{report}");
    assert!(report.contains("\n10\t2\n"), "{report}");
    assert!(report.contains("\n3\t1\n"), "{report}");
}

// REQ: OA-REG-103
#[test]
fn an_alert_past_the_rows_waits_and_the_worst_wait_is_the_longest_of_them() {
    // Eight warning alerts fill the eight rows from second 0. A ninth, an advisory, opens at 5 s
    // and is under them until the first of the eight closes at 60 s, when it takes a row.
    let mut load = AlertLoad::new();
    let eight: Vec<Alert> = (0..8u32)
        .map(|i| alert(100 + i, 200 + i, 0, 0, 10.0))
        .collect();
    for t in 0..=59i64 {
        let mut open = eight.clone();
        for a in &mut open {
            a.end_ns = t * S;
        }
        if t >= 5 {
            let mut late = alert(900, 901, 5, t, 100.0);
            late.end_ns = t * S;
            open.push(late);
        }
        load.frame(t * S, &open, &[], &[]);
    }
    let mut open: Vec<Alert> = eight[1..].to_vec();
    for a in &mut open {
        a.end_ns = 60 * S;
    }
    open.push(alert(900, 901, 5, 60, 100.0));
    load.frame(60 * S, &open, &[], &[alert(100, 200, 0, 59, 10.0)]);
    let report = load.report();
    // Eight held a row at once; the ninth waited 55 s for one.
    assert!(
        report.contains(
            "alerts that held a row in the frame they opened 8, that waited for one 1, that never held one 0; the worst wait for a row 55.0 s"
        ),
        "{report}"
    );
}

// REQ: OA-REG-103
#[test]
fn an_alert_that_never_gets_a_row_is_counted_and_its_wait_so_far_is_the_worst() {
    let mut load = AlertLoad::new();
    for t in 0..=30i64 {
        let mut open: Vec<Alert> = (0..8u32)
            .map(|i| alert(100 + i, 200 + i, 0, t, 5.0))
            .collect();
        open.push(alert(900, 901, 10, t.max(10), 100.0));
        for a in &mut open {
            a.end_ns = t * S;
        }
        let shown = if t >= 10 { &open[..] } else { &open[..8] };
        load.frame(t * S, shown, &[], &[]);
    }
    let report = load.report();
    assert!(report.contains("that never held one 1"), "{report}");
    assert!(
        report.contains(
            "the worst wait for a row 20.0 s (an alert still waiting at the end of the clip"
        ),
        "{report}"
    );
}

// REQ: OA-REG-103
#[test]
fn a_pair_moving_apart_never_sounds_and_one_closing_does() {
    let mut load = AlertLoad::new();
    // 10 km apart in latitude. Pair 1/2: 2 flies north at 200 m/s, away from 1: diverging.
    // Pair 3/4: 4 flies south toward 3: closing.
    let tracks = [
        track(1, 0, 0),
        track(2, 900_000, 200),
        track(3, 0, 0),
        track(4, 900_000, -200),
    ];
    let open = [alert(1, 2, 0, 0, 20.0), alert(3, 4, 0, 0, 20.0)];
    load.frame(0, &open, &tracks, &[]);
    load.frame(
        30 * S,
        &[],
        &tracks,
        &[alert(1, 2, 0, 30, 20.0), alert(3, 4, 0, 30, 20.0)],
    );
    let report = load.report();
    assert!(report.contains("alerts raised 2 "), "{report}");
    assert!(report.contains("sounded 1 "), "{report}");
    assert!(
        report.contains("because the pair was diverging 1"),
        "{report}"
    );
}

// REQ: OA-REG-103
#[test]
fn acted_on_needs_a_sound_a_pair_that_left_conflict_and_a_life_of_20_s() {
    let mut load = AlertLoad::new();
    let tracks = [track(1, 0, 0), track(2, 900_000, -200)];
    let mut ground = alert(5, 6, 0, 40, 20.0);
    ground.flags = oa_ca::AF_GROUND_CLOSED;
    for pair in [(1u32, 2u32), (3, 4), (5, 6), (7, 8)] {
        let mut tr = tracks.to_vec();
        tr.push(track(pair.0, 0, 0));
        tr.push(track(pair.1, 900_000, -200));
        load.frame(0, &[alert(pair.0, pair.1, 0, 0, 20.0)], &tr, &[]);
    }
    // 1/2 lives 40 s and resolves (acted); 3/4 lives 10 s and resolves (not acted: too short);
    // 5/6 ends by a ground report (not resolved); 7/8 is still open at the end.
    load.frame(
        41 * S,
        &[alert(7, 8, 0, 41, 20.0)],
        &[],
        &[alert(1, 2, 0, 40, 20.0), alert(3, 4, 0, 10, 20.0), ground],
    );
    let report = load.report();
    assert!(
        report.contains("after a life of at least 20 s: 1 of 3 closed alerts that sounded (33.3 %); the pair left conflict at any life: 2 (66.7 %)"),
        "{report}"
    );
    // The alert still open at the end is raised and sounded, not closed.
    assert!(report.contains("alerts raised 4 "), "{report}");
    assert!(report.contains("sounded 4 "), "{report}");
    assert!(
        line(&report, "sounded by grade").contains("warning 3"),
        "{report}"
    );
}

// REQ: OA-REG-103
#[test]
fn a_pair_with_no_track_in_the_frame_sounds() {
    let mut load = AlertLoad::new();
    load.frame(0, &[alert(1, 2, 0, 0, 20.0)], &[], &[]);
    let report = load.report();
    assert!(report.contains("sounded 1 "), "{report}");
    assert!(
        report.contains("because the pair was diverging 0"),
        "{report}"
    );
}

// REQ: OA-REG-103
#[test]
fn a_frame_dump_lists_the_open_alerts_in_the_order_of_the_list_with_both_aircraft() {
    use crate::scale_frame_dump::frame_dump;
    let track = |address: u32, lat_e7: i32, alt: i32| ObservedTrack {
        state_ns: 100 * 1_000_000_000,
        newest_source_ns: 97 * 1_000_000_000,
        address,
        lat_e7,
        lon_e7: -870_000_000,
        altitude_ft: alt,
        vertical_rate_fpm: 0,
        east_mmps: 100_000,
        north_mmps: 0,
        r95_mm: 20_000,
    };
    let tracks = [
        track(1, 410_000_000, 5000),
        track(2, 410_100_000, 5500),
        track(3, 420_000_000, 30_000),
        track(4, 420_100_000, 36_000),
    ];
    // The pair 3/4 has the longer time to loss, so it is listed second.
    let near = alert(1, 2, 90, 99, 20.0);
    let far = alert(3, 4, 90, 99, 90.0);
    let text = frame_dump(100 * 1_000_000_000, &[far, near], &tracks);
    assert!(text.contains("2 open alerts, 4 tracks"), "{text}");
    assert!(
        text.contains("distinct aircraft in open alerts 4"),
        "{text}"
    );
    let rows: Vec<&str> = text
        .lines()
        .skip_while(|l| !l.starts_with("rank\t"))
        .skip(1)
        .collect();
    assert_eq!(rows.len(), 2, "{text}");
    assert!(
        rows[0].starts_with("1\t") && rows[0].contains("\t000001\t000002\t"),
        "{}",
        rows[0]
    );
    assert!(
        rows[1].starts_with("2\t") && rows[1].contains("\t000003\t000004\t"),
        "{}",
        rows[1]
    );
    // The age of the newest report is 3 s and the pair 1/2 is 0.01 degree, 0.6 NM, apart.
    assert!(rows[0].contains("\t3.0\t"), "{}", rows[0]);
    assert!(rows[0].contains("\t0.60\t500\t"), "{}", rows[0]);
    // A pair with a track missing from the frame is said so and counted.
    let lost = frame_dump(100 * 1_000_000_000, &[alert(1, 9, 90, 99, 20.0)], &tracks);
    assert!(lost.contains("a track is not in the frame"), "{lost}");
    assert!(lost.contains("a track missing from the frame 1"), "{lost}");
}
