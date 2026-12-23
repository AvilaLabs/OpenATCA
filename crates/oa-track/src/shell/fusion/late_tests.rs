//! Reports of a processed bucket (OA-TRK-088): each is used at its own time when it is young
//! enough, and what a closed bucket kept true still holds for it. Synthetic only; the aircraft of
//! the address tests, flying east at 100 m/s from 40 km east and 20 km north of the radar.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::addr_adopt_tests::{lat_lon, live_keys, make_fusion, report, scans};
use super::*;
use crate::types::{DEFAULT_CONFIG, NO_IDENT, O_HAS_ALT};

/// A snapshot that holds a fusion is shared between threads (the node check does it), so a field
/// that cannot be must not get in: this does not compile then.
const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Fusion>();
};

const NS: i64 = 1_000_000_000;
const ADDR: u32 = 0xA1_2345;
const OTHER: u32 = 0xB1_2345;
const CODE: u16 = 0o4321;

/// A noiseless plot of the aircraft `dy` metres north of the line, at `t_s`.
fn plot_at(t_s: f64, dy: f64, addr: u32, code: u16) -> RadarPlot {
    let (lat, lon) = lat_lon(40_000.0 + 100.0 * t_s, 20_000.0 + dy);
    let g = radar_geom(&super::tests::SITE);
    let (rho, az) = polar_of(&g, lat, lon, 20_000.0 * FT_M);
    RadarPlot {
        time_ns: (t_s * 1e9).round() as i64,
        range_m: rho,
        az_deg: az,
        alt_ft: 20_000,
        addr,
        label: NO_ADDR,
        mode_a: code,
        primary_only: false,
    }
}

/// One frame of the session: what arrived is offered and the fusion goes to the end of `second`.
fn frame(
    f: &mut Fusion,
    second: i64,
    plots: &[RadarPlot],
    adsb: &[Measurement],
    out: &mut TrackOutput,
) {
    fusion_plots(f, 0, plots);
    for m in adsb {
        fusion_adsb(f, m);
    }
    fusion_advance(f, (second + 1) * NS, out);
}

/// A fusion with the reports of `lines` (address and metres north) each second to `seconds`.
fn tracked(lines: &[(u32, f64)], seconds: i64) -> (Fusion, TrackOutput) {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    for s in 1..=seconds {
        let adsb: Vec<Measurement> = lines
            .iter()
            .map(|&(a, dy)| report(a, s as f64, dy, 20_000, NO_IDENT))
            .collect();
        frame(&mut f, s, &[], &adsb, &mut out);
    }
    (f, out)
}

// Past the work limit of an advance, processed buckets wait, one bucket each advance at the
// least, oldest first, and none is dropped. A bucket not processed before is not held back.
// What the tracker has no room for counts for its source: an ADS-B report, and a radar birth.
// A track that took a plot of this second in an earlier advance is left out of the assignment,
// so a plot nearer to it goes to the other track whose gate it lies in.
/// The radar's scans of one aircraft for a minute, each with a second return `dt_s` seconds after
/// it and `daz` degrees off. `late` gives the two to separate advances after their second is
/// processed; else each arrives in its own second. Returns the candidates confirmed and the most
/// tracks live at the end of any second.
fn two_returns(dt_s: f64, daz: f64, adsb: bool, late: bool) -> (u64, usize) {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    let mut plots: Vec<(i64, RadarPlot)> = Vec::new();
    for scan in 0..14 {
        let t = 1.7 + 4.8 * f64::from(scan);
        let first = plot_at(t, 0.0, NO_ADDR, CODE);
        let mut second = plot_at(t + dt_s, 0.0, NO_ADDR, CODE);
        second.az_deg += daz;
        let at = first.time_ns / NS;
        let wait = i64::from(late);
        plots.push((if late { at + 2 } else { at }, first));
        plots.push((second.time_ns / NS + 3 * wait, second));
    }
    let mut most = 0;
    for s in 1..=70_i64 {
        let now: Vec<RadarPlot> = plots
            .iter()
            .filter(|&&(at, _)| at == s)
            .map(|&(_, p)| p)
            .collect();
        let reports = if adsb {
            vec![report(ADDR, s as f64, 0.0, 20_000, NO_IDENT)]
        } else {
            Vec::new()
        };
        frame(&mut f, s, &now, &reports, &mut out);
        most = most.max(live_keys(&f).len());
    }
    (fusion_stats(&f).cand_confirmed, most)
}

// A second return of one aircraft, a few milliseconds to 200 ms after the first or up to a degree
// off, never has more tracks live when the two arrive in separate advances than when both are on
// time. (How many short-lived radar tracks come and go is printed, not asserted.)
// REQ: OA-TRK-088
#[test]
fn a_second_return_every_scan_makes_no_more_tracks_late_than_on_time() {
    let mut worse = Vec::new();
    for (dt_s, daz) in [
        (0.001, 0.0),
        (0.05, 0.0),
        (0.2, 0.0),
        (0.0, 0.2),
        (0.0, 1.0),
        (0.001, 0.2),
        (0.001, 0.5),
        (0.001, 1.0),
        (0.2, 1.0),
    ] {
        for adsb in [false, true] {
            let on = two_returns(dt_s, daz, adsb, false);
            let late = two_returns(dt_s, daz, adsb, true);
            println!("RETURNS dt {dt_s} daz {daz} adsb {adsb}: on time {on:?} late {late:?}");
            if late.1 > on.1 {
                worse.push((dt_s, daz, adsb, on, late));
            }
        }
    }
    assert!(worse.is_empty(), "{worse:?}");
}

/// Fifty aircraft without ADS-B 6 km apart, scanned by one radar of `period_s` for three minutes,
/// each plot `0..spread_ms` late by its own delay. Returns the candidates started and confirmed
/// and the aircraft with no track, or with more than one, at the end.
fn fifty_silent(period_s: f64, spread_ms: u64, seed: u64) -> (u64, u64, usize, usize) {
    let sites = [RadarSite {
        period_ns: (period_s * 1e9) as i64,
        ..super::tests::SITE
    }];
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 18,
            ..DEFAULT_CONFIG
        },
        &sites,
    );
    let mut c = fusion_config(tc);
    c.registration = false;
    let mut f = fusion_new(&c, &sites).unwrap();
    let mut out = output_new(1 << 18);
    let mut plots: Vec<(i64, RadarPlot)> = Vec::new();
    for i in 0..50u64 {
        let phase = period_s * i as f64 / 50.0;
        let mut k = 0u64;
        loop {
            let t = 0.3 + phase + period_s * k as f64;
            if t >= 180.0 {
                break;
            }
            let p = plot_at(t, i as f64 * 6_000.0, NO_ADDR, CODE);
            let delay = if spread_ms == 0 {
                0
            } else {
                (mixed(seed * 1_000 + i, k) % spread_ms) as i64 * 1_000_000
            };
            plots.push(((p.time_ns + delay) / NS, p));
            k += 1;
        }
    }
    let mut next = 0;
    plots.sort_by_key(|&(at, p)| (at, p.time_ns));
    for s in 0..=195_i64 {
        let from = next;
        while plots.get(next).is_some_and(|&(at, _)| at == s) {
            next += 1;
        }
        let now: Vec<RadarPlot> = plots[from..next].iter().map(|&(_, p)| p).collect();
        frame(&mut f, s, &now, &[], &mut out);
        if s == 180 {
            break;
        }
    }
    // Each aircraft's place at the end, and the tracks within 2 km of it.
    let at_ns = 180 * NS;
    let places: Vec<(f64, f64)> = live_keys(&f)
        .iter()
        .filter_map(|&k| tracker_predict_checked(&f.tracker, k, at_ns).ok())
        .map(|(row, _, _)| (f64::from(row.lat_e7) / 1e7, f64::from(row.lon_e7) / 1e7))
        .collect();
    let (mut none, mut two) = (0, 0);
    for i in 0..50u64 {
        let (lat, lon) = lat_lon(40_000.0 + 100.0 * 180.0, 20_000.0 + i as f64 * 6_000.0);
        let near = places
            .iter()
            .filter(|p| (p.0 - lat).abs() < 0.018 && (p.1 - lon).abs() < 0.024)
            .count();
        none += usize::from(near == 0);
        two += usize::from(near > 1);
    }
    let st = fusion_stats(&f);
    (st.cand_started, st.cand_confirmed, none, two)
}

// With latency that varies by less than a scan, every aircraft is tracked, by one track, and no
// candidate is confirmed beside it.
// REQ: OA-TRK-088
#[test]
fn latency_that_varies_by_less_than_a_scan_gives_one_track_each() {
    let mut worse = Vec::new();
    for period_s in [4.8, 12.0] {
        for spread_ms in [500, 1_000, 2_500, 4_000] {
            let (mut most_started, mut bad) = (0, 0);
            for seed in 0..20 {
                let (started, confirmed, none, two) = fifty_silent(period_s, spread_ms, seed);
                most_started = most_started.max(started);
                if (confirmed, none, two) != (50, 0, 0) {
                    bad += 1;
                    worse.push((period_s, spread_ms, seed, started, confirmed, none, two));
                }
            }
            println!("SPREAD period {period_s} spread {spread_ms}: most candidates {most_started}, runs not one each {bad}");
        }
    }
    assert!(worse.is_empty(), "{worse:?}");
}

// REQ: OA-TRK-088
#[test]
fn a_track_served_in_the_second_takes_no_part_in_its_later_passes() {
    let (mut f, mut out) = tracked(&[(ADDR, 0.0), (OTHER, 300.0)], 20);
    let first = plot_at(15.2, -100.0, NO_ADDR, CODE);
    frame(&mut f, 21, &[first], &[], &mut out);
    let second = plot_at(15.6, 120.0, NO_ADDR, CODE);
    frame(&mut f, 22, &[second], &[], &mut out);
    let st = fusion_stats(&f);
    assert_eq!(
        (st.plots_applied, st.plots_second_of_scan, st.cand_started),
        (2, 0, 0),
        "{st:?}"
    );
}

// Past the reports the closing pass looks at, the order of the late ones still puts an emergency
// code first.
// REQ: OA-TRK-088
#[test]
fn every_late_squawk_of_7700_is_kept_however_many_there_are() {
    let lines: Vec<(u32, f64)> = (0..70u32)
        .map(|i| (ADDR + i, f64::from(i) * 2_000.0))
        .collect();
    let (mut f, mut out) = tracked(&lines, 10);
    frame(&mut f, 20, &[], &[], &mut out);
    let pairs: Vec<Measurement> = lines
        .iter()
        .flat_map(|&(a, dy)| [0o1200, 0o7700].map(|code| report(a, 15.0, dy, 20_000, code)))
        .collect();
    frame(&mut f, 21, &[], &pairs, &mut out);
    let kept = lines
        .iter()
        .filter(|&&(a, _)| tracker_observed_ident(&f.tracker, a) == Some(0o7700))
        .count();
    assert_eq!(kept, 70);
}

// REQ: OA-TRK-088
#[test]
fn reports_and_births_refused_for_want_of_room_count_for_their_source() {
    let mut f = make_fusion(|c| c.tracker.max_tracks = 1);
    let mut out = output_new(1 << 18);
    for s in 1..=10 {
        let adsb = [report(ADDR, s as f64, 0.0, 20_000, NO_IDENT)];
        frame(&mut f, s, &[], &adsb, &mut out);
    }
    let other = [report(OTHER, 11.0, 5_000.0, 20_000, NO_IDENT)];
    frame(&mut f, 11, &[], &other, &mut out);
    assert_eq!(fusion_stats(&f).adsb_refused_room, 1);
    for (second, t) in [(15, 15.0), (20, 19.8), (25, 24.6)] {
        let plot = plot_at(t, 9_000.0, NO_ADDR, CODE);
        frame(&mut f, second, &[plot], &[], &mut out);
    }
    let st = fusion_stats(&f);
    assert!(st.track_refused >= 1, "{st:?}");
    assert_eq!(st.plots_lost_radar[0], st.track_refused);
}

// REQ: OA-TRK-088
#[test]
fn late_buckets_past_the_work_limit_are_taken_by_the_next_advances() {
    let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
    f.late_work_max = 1;
    let done = fusion_stats(&f).processed;
    let late: Vec<Measurement> = (15..19)
        .map(|t| report(OTHER, t as f64, 5_000.0, 20_000, NO_IDENT))
        .collect();
    let new = report(ADDR, 21.0, 0.0, 20_000, NO_IDENT);
    let mut waits = Vec::new();
    for second in 21..=24 {
        let adsb = match second {
            21 => late.iter().copied().chain([new]).collect(),
            _ => Vec::new(),
        };
        frame(&mut f, second, &[], &adsb, &mut out);
        let st = fusion_stats(&f);
        waits.push((st.processed - done, st.late_work_waits, st.late_waits_run));
    }
    // The last: advances in a row that left something waiting.
    assert_eq!(waits, [(2, 3, 1), (3, 5, 2), (4, 6, 3), (5, 6, 0)]);
    let st = fusion_stats(&f);
    assert_eq!((st.adsb_late, st.adsb_past_window), (0, 0));
    assert!(tracker_predict_checked(&f.tracker, OTHER, 24 * NS).is_ok());
    // With no work at all allowed, a wait ends when it passes the bound, and is counted.
    f.late_work_max = 0;
    let stale = report(OTHER, 20.0, 5_000.0, 20_000, NO_IDENT);
    frame(&mut f, 25, &[], &[stale], &mut out);
    for second in 26..=40 {
        let new = report(ADDR, second as f64, 0.0, 20_000, NO_IDENT);
        frame(&mut f, second, &[], &[new], &mut out);
    }
    assert_eq!(fusion_stats(&f).adsb_late, 1);
    assert!(f.pend_adsb.is_empty());
}

// REQ: OA-TRK-088
#[test]
fn a_late_plot_is_compared_with_the_track_at_the_plots_time_and_applied() {
    for addr in [NO_ADDR, ADDR] {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
        // 8 s old, when the track is 800 m farther east.
        let next = [report(ADDR, 21.0, 0.0, 20_000, NO_IDENT)];
        frame(
            &mut f,
            21,
            &[plot_at(13.0, 0.0, addr, CODE)],
            &next,
            &mut out,
        );
        let st = *fusion_stats(&f);
        assert_eq!(
            (st.plots_applied, st.plots_reopened, st.plots_late),
            (1, 1, 0),
            "addr {addr:x}"
        );
        assert_eq!((st.hard_mismatch, st.unassigned), (0, 0), "addr {addr:x}");
        assert_eq!((st.plots_superseded, st.plots_past_window), (0, 0));
        assert_eq!(tracker_stats(&f.tracker).late_ring, 0);
        assert_eq!(fusion_plots_unaccounted(&f), 0);
        // The track at the frame is where the aircraft is.
        let (row, _, _) = tracker_predict_checked(&f.tracker, ADDR, 21 * NS).unwrap();
        let (lat, lon) = lat_lon(40_000.0 + 2_100.0, 20_000.0);
        assert!((f64::from(row.lat_e7) / 1e7 - lat).abs() < 0.001);
        assert!((f64::from(row.lon_e7) / 1e7 - lon).abs() < 0.001);
    }
}

// REQ: OA-TRK-088
#[test]
fn a_report_older_than_the_bound_is_dropped_and_counted_by_source() {
    let offer = |bound: i64| {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
        f.cfg.late_bound_ns = bound;
        // The newest processed bucket ends at 22 s when these are processed: 12 s is 10 s old.
        frame(&mut f, 21, &[], &[], &mut out);
        let plots = [
            plot_at(11.999_999_999, 0.0, NO_ADDR, CODE),
            plot_at(12.0, 0.0, NO_ADDR, CODE),
        ];
        let adsb = [
            report(OTHER, 11.999_999_999, 3_000.0, 20_000, NO_IDENT),
            report(OTHER, 12.0, 3_000.0, 20_000, NO_IDENT),
        ];
        frame(&mut f, 22, &plots, &adsb, &mut out);
        assert_eq!(fusion_plots_unaccounted(&f), 0);
        // The radars-split detector counts a plot dropped here as late.
        assert_eq!(
            fusion_split_stats(&f).reject_ignored_late,
            fusion_stats(&f).plots_late
        );
        *fusion_stats(&f)
    };
    let st = offer(LATE_BOUND_NS);
    assert_eq!(LATE_BOUND_NS, 10 * NS);
    assert_eq!((st.plots_late, st.adsb_late), (1, 1));
    assert_eq!((st.plots_reopened, st.adsb_reopened), (1, 1));
    assert_eq!(st.plots_lost_radar[0], 1);
    assert_eq!(st.plots_in_radar[0], 2);
    let st = offer(0);
    assert_eq!((st.plots_late, st.adsb_late), (2, 2));
}

// REQ: OA-TRK-088
#[test]
fn a_late_plot_of_a_scan_the_track_already_has_is_not_applied() {
    for addr in [NO_ADDR, ADDR] {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
        frame(&mut f, 21, &[plot_at(13.0, 0.0, addr, CODE)], &[], &mut out);
        assert_eq!(fusion_stats(&f).plots_applied, 1);
        // A second plot of the scan in a later frame, then the first again in another.
        frame(&mut f, 22, &[plot_at(13.3, 0.0, addr, CODE)], &[], &mut out);
        frame(&mut f, 23, &[plot_at(13.0, 0.0, addr, CODE)], &[], &mut out);
        let st = *fusion_stats(&f);
        // An addressed plot is its address's and is deferred; an anonymous one at another time
        // is another return, which may start a candidate as it would on time.
        let other_return = u64::from(addr == NO_ADDR);
        assert_eq!(
            (
                st.plots_applied,
                st.plots_second_of_scan,
                st.plots_duplicate,
                st.cand_started
            ),
            (1, 1 - other_return, 1, other_return),
            "addr {addr:x}"
        );
        assert_eq!(fusion_plots_unaccounted(&f), 0);
        // The next scan's is taken.
        frame(&mut f, 24, &[plot_at(17.8, 0.0, addr, CODE)], &[], &mut out);
        assert_eq!(fusion_stats(&f).plots_applied, 2, "addr {addr:x}");
        // A plot of an older scan than the one now held is superseded, and is no loss.
        let lost = fusion_stats(&f).plots_lost_radar[0];
        frame(&mut f, 25, &[plot_at(15.2, 0.0, addr, CODE)], &[], &mut out);
        let st = fusion_stats(&f);
        assert_eq!(
            (
                st.plots_applied,
                st.plots_superseded,
                st.plots_lost_radar[0]
            ),
            (2, 1, lost),
            "addr {addr:x}"
        );
    }
}

// A candidate holds a newer scan than a plot that arrives after it: the plot is superseded and
// starts no second candidate, after one hit or two.
// REQ: OA-TRK-088
#[test]
fn an_older_scan_that_arrives_after_a_newer_one_starts_no_second_candidate() {
    for (first, older) in [(&[17.8][..], 13.0), (&[13.0, 22.6][..], 17.8)] {
        let mut f = make_fusion(|_| {});
        let mut out = output_new(1 << 18);
        for (second, &t) in (18..).step_by(5).zip(first) {
            frame(
                &mut f,
                second,
                &[plot_at(t, 0.0, NO_ADDR, CODE)],
                &[],
                &mut out,
            );
        }
        assert_eq!(fusion_stats(&f).cand_started, 1, "{older}");
        frame(
            &mut f,
            25,
            &[plot_at(older, 0.0, NO_ADDR, CODE)],
            &[],
            &mut out,
        );
        let st = *fusion_stats(&f);
        assert_eq!(
            (st.cand_started, st.plots_superseded, st.plots_lost_radar[0]),
            (1, 1, 0),
            "{older}"
        );
    }
}

// REQ: OA-TRK-088
#[test]
fn late_plots_between_two_tracks_are_held_and_one_scan_counts_once() {
    let (mut f, mut out) = tracked(&[(ADDR, 0.0), (OTHER, 100.0)], 20);
    let run = |f: &Fusion| {
        f.hold_run
            .iter()
            .map(|(_, h)| h.run)
            .max()
            .unwrap_or_default()
    };
    for (second, t, want) in [(21, 13.0, 1), (22, 13.2, 1), (23, 13.3, 1), (24, 17.8, 2)] {
        frame(
            &mut f,
            second,
            &[plot_at(t, 48.0, NO_ADDR, CODE)],
            &[],
            &mut out,
        );
        assert_eq!(run(&f), want, "plot at {t}");
    }
    let st = *fusion_stats(&f);
    assert_eq!((st.held, st.plots_applied), (4, 0));
}

// REQ: OA-TRK-088
#[test]
fn late_plots_of_one_scan_are_one_hit_toward_a_new_track() {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    // Four instants of the scan from 9.6 s to 14.4 s, each in a frame of its own.
    for (second, t) in [(13, 12.0), (14, 12.3), (15, 12.6), (16, 12.9)] {
        frame(
            &mut f,
            second,
            &[plot_at(t, 0.0, NO_ADDR, CODE)],
            &[],
            &mut out,
        );
    }
    let st = *fusion_stats(&f);
    assert_eq!(st.cand_confirmed, 0);
    assert!(live_keys(&f).is_empty());
}

/// Runs the session's frames with each plot arriving `plot_s` seconds after its time and each
/// report `adsb_s` after its own, until everything has arrived.
fn delayed(
    f: &mut Fusion,
    plots: &[RadarPlot],
    adsb: &[Measurement],
    (plot_s, adsb_s): (i64, i64),
    reverse: bool,
) -> TrackOutput {
    let mut out = output_new(1 << 18);
    let end = plots
        .iter()
        .map(|p| p.time_ns + plot_s * NS)
        .chain(adsb.iter().map(|m| m.toa_ns + adsb_s * NS))
        .max()
        .unwrap()
        / NS
        + 2;
    let arrives = |t_ns: i64, delay: i64, second: i64| {
        let at = t_ns + delay * NS;
        at <= second * NS && at > (second - 1) * NS
    };
    for second in 0..=end {
        let mut p: Vec<RadarPlot> = plots
            .iter()
            .filter(|p| arrives(p.time_ns, plot_s, second))
            .copied()
            .collect();
        let mut a: Vec<Measurement> = adsb
            .iter()
            .filter(|m| arrives(m.toa_ns, adsb_s, second))
            .copied()
            .collect();
        if reverse {
            p.reverse();
            a.reverse();
        }
        frame(f, second, &p, &a, &mut out);
    }
    out
}

/// Two reported aircraft, and a radar-only one 6 km south that begins to report at 60 s.
fn world() -> (Vec<RadarPlot>, Vec<Measurement>) {
    let mut plots = Vec::new();
    for dy in [0.0, 3_000.0, -6_000.0] {
        plots.extend(scans(20, dy, 20_000, CODE));
    }
    // Not the scan at time 0: a late plot of it would find the tracks the reports have made since.
    plots.retain(|p| p.time_ns > 0);
    plots.sort_by_key(|p| (p.time_ns, p.az_deg.to_bits()));
    let mut adsb = Vec::new();
    for s in 1..=96 {
        adsb.push(report(ADDR, f64::from(s), 0.0, 20_000, NO_IDENT));
        adsb.push(report(OTHER, f64::from(s), 3_000.0, 20_000, NO_IDENT));
        if s >= 60 {
            adsb.push(report(0xC1_2345, f64::from(s), -6_000.0, 20_000, CODE));
        }
    }
    (plots, adsb)
}

// REQ: OA-TRK-088
#[test]
fn late_plots_give_the_tracks_applications_adoption_and_registration_of_plots_on_time() {
    let (plots, adsb) = world();
    let run = |plot_s: i64| {
        let mut f = make_fusion(|c| c.registration = true);
        delayed(&mut f, &plots, &adsb, (plot_s, 0), false);
        let st = *fusion_stats(&f);
        let tracks: Vec<(u32, i64, i64)> = fusion_radar_tracks(&f)
            .iter()
            .map(|r| (r.key, r.first_ns, r.confirm_ns))
            .collect();
        let (reg, _) = fusion_registration(&f, 0).unwrap();
        (
            st,
            tracks,
            reg.used + reg.building,
            reg.range_m,
            live_keys(&f),
        )
    };
    let (on_time, tracks, residuals, range_m, keys) = run(0);
    let (late, late_tracks, late_residuals, late_range_m, late_keys) = run(3);
    assert_eq!((late.plots_late, late.plots_second_of_scan), (0, 0));
    assert_eq!(tracks.len(), 1);
    assert_eq!(late_tracks, tracks);
    assert_eq!((on_time.adopt_taken, late.adopt_taken), (1, 1));
    assert_eq!(late_keys, keys);
    assert_eq!(late.plots_applied, on_time.plots_applied);
    assert_eq!(
        (
            late.held,
            late.hard_mismatch,
            late.unassigned,
            late.cand_confirmed
        ),
        (
            on_time.held,
            on_time.hard_mismatch,
            on_time.unassigned,
            on_time.cand_confirmed
        )
    );
    assert!(residuals > 0);
    assert_eq!(late_residuals, residuals);
    assert!(
        (late_range_m - range_m).abs() < 10.0,
        "{late_range_m} {range_m}"
    );
}

// REQ: OA-TRK-088
#[test]
fn a_late_report_of_a_new_address_takes_the_radar_track_where_it_was_then() {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    for p in scans(14, 0.0, 20_000, CODE) {
        let second = p.time_ns / NS + 1;
        frame(&mut f, second, &[p], &[], &mut out);
    }
    // 6 s old: the radar track has moved 500 m on since.
    frame(
        &mut f,
        69,
        &[],
        &[report(ADDR, 63.0, 0.0, 20_000, CODE)],
        &mut out,
    );
    let st = *fusion_stats(&f);
    assert_eq!(st.adopt_taken, 1);
    assert_eq!(live_keys(&f), vec![ADDR]);
}

// REQ: OA-TRK-088
#[test]
fn a_radar_track_and_an_address_track_still_become_one_when_the_plots_are_late() {
    let mut f = make_fusion(|_| {});
    let plots = scans(14, 0.0, 20_000, CODE);
    let adsb: Vec<Measurement> = (12..=66)
        .map(|s| {
            let code = if s < 16 { NO_IDENT } else { CODE };
            report(ADDR, f64::from(s), 0.0, 20_000, code)
        })
        .collect();
    // The reports are late too, so every bucket that is processed is a late one.
    delayed(&mut f, &plots, &adsb, (3, 3), false);
    let st = *fusion_stats(&f);
    assert_eq!((st.adopt_taken, st.adopt_retired), (0, 1));
    assert_eq!(live_keys(&f), vec![ADDR]);
}

// REQ: OA-TRK-088
#[test]
fn the_order_of_late_reports_inside_one_frame_does_not_show() {
    let (mut plots, mut adsb) = world();
    // Two radar-only aircraft seen at the same instants: their keys are given in plot order.
    for dy in [-12_000.0, -20_000.0] {
        plots.extend(scans(20, dy, 20_000, CODE));
    }
    plots.sort_by_key(|p| (p.time_ns, p.az_deg.to_bits()));
    adsb.sort_by_key(|m| (m.toa_ns, m.addr));
    let run = |reverse: bool| {
        let mut f = make_fusion(|c| c.registration = true);
        let out = delayed(&mut f, &plots, &adsb, (3, 1), reverse);
        (format!("{out:?}"), format!("{:?}", fusion_stats(&f)))
    };
    let forward = run(false);
    assert!(forward == run(false), "a replay gives the same bytes");
    assert!(forward == run(true), "the order within a frame shows");
}

// Two reports of one aircraft and one time that differ only in the squawk: the one the track keeps
// does not depend on which of them arrived first.
// REQ: OA-TRK-088
#[test]
fn a_late_squawk_of_7700_does_not_depend_on_the_order_of_arrival() {
    let run = |codes: [u16; 2], reverse: bool| {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 10);
        frame(&mut f, 20, &[], &[], &mut out);
        let mut pair = codes.map(|code| report(ADDR, 15.0, 0.0, 20_000, code));
        if reverse {
            pair.reverse();
        }
        frame(&mut f, 21, &[], &pair, &mut out);
        assert_eq!(fusion_stats(&f).adsb_reopened, 2);
        (format!("{out:?}"), tracker_observed_ident(&f.tracker, ADDR))
    };
    // The second being closed, where reports of one time keep their order of arrival.
    let closing = |reverse: bool| {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 10);
        let mut pair = [0o1200, 0o7700].map(|code| report(ADDR, 11.0, 0.0, 20_000, code));
        if reverse {
            pair.reverse();
        }
        let other = report(OTHER, 11.0, 5_000.0, 20_000, NO_IDENT);
        frame(&mut f, 11, &[], &[pair[0], other, pair[1]], &mut out);
        assert_eq!(fusion_stats(&f).adsb_reopened, 0);
        (format!("{out:?}"), tracker_observed_ident(&f.tracker, ADDR))
    };
    assert_eq!(closing(false), closing(true));
    assert_eq!(closing(false).1, Some(0o7700));
    for codes in [[0o1200, 0o7700], [0o1200, 0o4321]] {
        assert_eq!(run(codes, false), run(codes, true), "{codes:?}");
    }
    assert_eq!(run([0o1200, 0o7700], false).1, Some(0o7700));
}

// REQ: OA-TRK-088
#[test]
fn a_late_plot_far_older_than_the_newest_report_gives_no_registration_residual() {
    let mut f = make_fusion(|c| c.registration = true);
    let mut out = output_new(1 << 18);
    for s in 1..=20 {
        let adsb = [report(ADDR, f64::from(s), 0.0, 20_000, NO_IDENT)];
        frame(&mut f, i64::from(s), &[], &adsb, &mut out);
    }
    let offered = |f: &Fusion| {
        let (r, _) = fusion_registration(f, 0).unwrap();
        r.used + r.building + r.rejected + r.ignored
    };
    // 7 s older than the newest report: the track is only extrapolated back to it.
    frame(
        &mut f,
        21,
        &[plot_at(13.0, 0.0, NO_ADDR, CODE)],
        &[],
        &mut out,
    );
    assert_eq!((fusion_stats(&f).plots_applied, offered(&f)), (1, 0));
    frame(
        &mut f,
        22,
        &[plot_at(18.0, 0.0, NO_ADDR, CODE)],
        &[],
        &mut out,
    );
    assert_eq!((fusion_stats(&f).plots_applied, offered(&f)), (2, 1));
}

// REQ: OA-TRK-088
#[test]
fn a_report_older_than_one_applied_does_not_move_the_tracks_record_back() {
    let (mut f, _) = tracked(&[(ADDR, 0.0)], 3);
    let newer = f.keyinfo.get(&ADDR).copied().unwrap();
    note_adsb(&mut f, &report(ADDR, 2.0, 0.0, 20_000, NO_IDENT));
    let after = f.keyinfo.get(&ADDR).copied().unwrap();
    assert_eq!(after.last_adsb_ns, newer.last_adsb_ns);
    assert_eq!(after.direct_n, newer.direct_n);
    assert_eq!(after.adsb_n, newer.adsb_n + 1);
}

// REQ: OA-TRK-088
#[test]
fn a_track_moved_back_keeps_its_height_and_flags_and_only_in_a_late_bucket() {
    let (mut f, _) = tracked(&[(ADDR, 0.0)], 20);
    let (on_time, _, _) = forecast_at(&f, ADDR, 10 * NS).unwrap();
    assert_eq!(
        on_time.t_ns,
        20 * NS,
        "the newest state, as the tracker answers"
    );
    f.late = true;
    let (lat, lon) = lat_lon(41_000.0, 20_000.0);
    // From the history, and past it (the ring holds the reports from 9 s on) from the newest
    // state moved back, whose uncertainty grows with the time.
    let mut var = Vec::new();
    for bucket in [10, 5] {
        f.done_bucket = bucket;
        let (back, _, _) = forecast_at(&f, ADDR, 10 * NS).unwrap();
        assert_eq!(back.t_ns, 10 * NS, "bucket {bucket}");
        assert!(back.flags & O_HAS_ALT != 0);
        assert!((f64::from(back.lat_e7) / 1e7 - lat).abs() < 0.000_5);
        assert!((f64::from(back.lon_e7) / 1e7 - lon).abs() < 0.000_5);
        var.push(f64::from(back.pos_cov_m2[0]));
    }
    // A turn of 3 degrees a second at 100 m/s over 10 s is 262 m.
    assert!(var[1] > var[0] + 250.0 * 250.0, "{var:?}");
}

/// The seconds of the step-time measurement.
const STEP_SECONDS: i64 = 60;

/// The case of the step-time measurement in which every plot comes again 0.3 s later with another code.
const AGAIN: &str = "late, every plot sent again with another code";

/// The step-time measurement's radars and traffic.
struct StepTraffic {
    sites: Vec<RadarSite>,
    /// Every report and plot, with its latency in milliseconds.
    adsb: Vec<(u64, Measurement)>,
    plots: Vec<(u64, usize, RadarPlot)>,
}

/// 10,000 aircraft and 16 radars for [`STEP_SECONDS`].
fn step_traffic() -> StepTraffic {
    const N: usize = 10_000;
    const RADARS: usize = 16;
    let base = super::tests::SITE;
    let frame = oa_geo::aeqd::frame_new(base.lat_deg, base.lon_deg);
    let geo = |x: f64, y: f64| oa_geo::aeqd::unproject(&frame, x, y).unwrap();
    let sites: Vec<RadarSite> = (0..RADARS)
        .map(|i| {
            let (lat_deg, lon_deg) = geo(
                -150_000.0 + 100_000.0 * (i % 4) as f64,
                -150_000.0 + 100_000.0 * (i / 4) as f64,
            );
            RadarSite {
                lat_deg,
                lon_deg,
                period_ns: if i % 2 == 0 {
                    4_800_000_000
                } else {
                    12_000_000_000
                },
                sensor: 1 + i as u16,
                ..base
            }
        })
        .collect();
    // A grid 4 km apart, neighbours 2,000 ft apart, flying east at 100 m/s.
    let alt = |i: usize| 4_000 + 2_000 * ((i + i / 100) % 15) as i32;
    let start = |i: usize| {
        (
            -200_000.0 + 4_000.0 * (i % 100) as f64,
            -200_000.0 + 4_000.0 * (i / 100) as f64,
        )
    };
    let hash = |a: usize, b: i64| {
        ((a as u64)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add((b as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F))
            >> 1) as i64
    };
    let mut adsb: Vec<(u64, Measurement)> = Vec::new();
    let mut plots: Vec<(u64, usize, RadarPlot)> = Vec::new();
    for i in 0..N {
        let (x, y) = start(i);
        for s in 1..STEP_SECONDS {
            let t_ns = s * NS + hash(i, s) % 1_000 * 1_000_000;
            let (lat, lon) = geo(x + 100.0 * t_ns as f64 / 1e9, y);
            let mut m = report(0xA0_0000 + i as u32, 0.0, 0.0, alt(i), NO_IDENT);
            m.toa_ns = t_ns;
            m.lat_e7 = (lat * 1e7).round() as i32;
            m.lon_e7 = (lon * 1e7).round() as i32;
            adsb.push(((100 + hash(i, s + 1_000) % 901) as u64, m));
        }
    }
    for (r, site) in sites.iter().enumerate() {
        let g = radar_geom(site);
        for i in 0..N {
            let (x, y) = start(i);
            let phase = hash(i + 7 * r, 0) % site.period_ns;
            let mut t_ns = 5 * NS + phase;
            while t_ns < STEP_SECONDS * NS {
                let (lat, lon) = geo(x + 100.0 * t_ns as f64 / 1e9, y);
                let (rho, az) = polar_of(&g, lat, lon, f64::from(alt(i)) * FT_M);
                if rho < 90_000.0 && rho > 2_000.0 {
                    let mut p = plot_at(0.0, 0.0, NO_ADDR, CODE);
                    (p.time_ns, p.range_m, p.az_deg, p.alt_ft) = (t_ns, rho, az, alt(i));
                    plots.push(((300 + hash(i, t_ns) % 2_201) as u64, r, p));
                }
                t_ns += site.period_ns;
            }
        }
    }
    StepTraffic { sites, adsb, plots }
}

/// Step time and reserved memory with 10,000 aircraft and 16 radars: every report given to the
/// frame of its own second (none late, what the fusion costs when nothing is dropped), then the
/// same reports arriving late with the late bound at 0 (every report of a processed second dropped,
/// as before OA-TRK-088's bound) and at its value. Run with `--release -- --ignored --nocapture`.
#[test]
#[ignore = "timing measurement, release mode"]
fn late_step_time_at_10_000_aircraft() {
    let StepTraffic { sites, adsb, plots } = step_traffic();
    for (name, bound, on_time, gap, new_at) in [
        ("on time", LATE_BOUND_NS, true, false, 0),
        (AGAIN, LATE_BOUND_NS, false, false, 0),
        ("late, bound 0 s", 0, false, false, 0),
        ("late, bound 10 s", LATE_BOUND_NS, false, false, 0),
        (
            "nothing from 30 s to 59 s, then all of it",
            LATE_BOUND_NS,
            false,
            true,
            0,
        ),
        (
            "late, every address new at 31 s",
            LATE_BOUND_NS,
            false,
            false,
            31,
        ),
    ] {
        // The frame each report is given to: that of its own second, or the first after it has
        // arrived.
        let frame_of = |t_ns: i64, latency_ms: u64| {
            let at = if on_time {
                (t_ns / NS) as usize
            } else {
                ((t_ns + latency_ms as i64 * 1_000_000 + NS - 1) / NS) as usize
            };
            if gap && (30..59).contains(&at) {
                59
            } else {
                at
            }
        };
        let mut adsb_at: Vec<Vec<Measurement>> = vec![Vec::new(); STEP_SECONDS as usize + 4];
        for &(latency, m) in &adsb {
            if m.toa_ns < new_at * NS {
                continue;
            }
            adsb_at[frame_of(m.toa_ns, latency)].push(m);
        }
        let mut plots_at: Vec<Vec<(usize, RadarPlot)>> =
            vec![Vec::new(); STEP_SECONDS as usize + 4];
        for &(latency, r, p) in &plots {
            plots_at[frame_of(p.time_ns, latency)].push((r, p));
            if name == AGAIN {
                let mode_a = CODE + 1;
                plots_at[frame_of(p.time_ns, latency + 300)].push((r, RadarPlot { mode_a, ..p }));
            }
        }
        let tc = fusion_tracker_config(
            &TrackerConfig {
                out_capacity: 1 << 19,
                max_tracks: 12_288,
                ..crate::types::DEFAULT_CONFIG
            },
            &sites,
        );
        let mut cfg = fusion_config(tc);
        cfg.registration = false;
        cfg.late_bound_ns = bound;
        let mut f = fusion_new_network(&cfg, &sites).unwrap();
        // As the session has it.
        fusion_set_addr_adopt(&mut f, true);
        let mut out = output_new(1 << 19);
        let mut step_ms = Vec::new();
        let mut worst_ms = 0.0f64;
        for second in 1..STEP_SECONDS as usize {
            output_clear(&mut out);
            let started = std::time::Instant::now();
            for m in &adsb_at[second] {
                fusion_adsb(&mut f, m);
            }
            for &(r, p) in &plots_at[second] {
                fusion_plots(&mut f, r, &[p]);
            }
            fusion_advance(&mut f, (second as i64 + 1) * NS, &mut out);
            let ms = started.elapsed().as_secs_f64() * 1e3;
            worst_ms = f64::max(worst_ms, ms);
            if second > 30 {
                step_ms.push(ms);
            }
        }
        step_ms.sort_by(f64::total_cmp);
        let st = fusion_stats(&f);
        println!(
            "{name}: step ms median {:.0}, max {:.0}; plots applied {}/{} late {} second of scan \
             {} scan notes refused {} held {} unassigned {} over the bucket cap {} displaced {} \
             refused pending {} mismatch {} waiting {}; ADS-B applied {}/{} late {}; tracks {}; \
             fusion bytes {}; decided apply {} deferred {} refused {} unknown {} work capped {} \
             unaccounted {}; plots lost {}; late work peak {} waits {}; history forecasts {}; adopted {}; step ms worst of all {:.0}",
            step_ms[step_ms.len() / 2],
            step_ms[step_ms.len() - 1],
            st.plots_applied,
            st.plots_in,
            st.plots_late,
            st.plots_second_of_scan,
            st.plot_scan_full,
            st.held,
            st.unassigned,
            st.bucket_plot_overflow,
            st.pending_plot_displaced,
            st.pending_plot_refused + st.pending_plot_protected_refused,
            st.hard_mismatch,
            f.pend_plots.len(),
            st.adsb_applied,
            st.adsb_in,
            st.adsb_late,
            live_keys(&f).len(),
            fusion_network_owned_bytes(&f),
            st.plots_decided_apply,
            st.plots_decided_deferred,
            st.plots_decided_refused,
            st.plots_decided_unknown,
            st.bucket_work_capped,
            fusion_plots_unaccounted(&f),
            (0..16).map(|r| st.plots_lost_radar[r]).sum::<u64>(),
            st.late_work_peak,
            st.late_work_waits,
            f.history_forecasts.load(Ordering::Relaxed),
            st.adopt_retired + st.adopt_taken,
            worst_ms,
        );
    }
}

// REQ: OA-TRK-088
// REQ: OA-TRK-431
#[test]
fn a_late_plot_the_track_takes_is_told_to_the_radars_split_detector() {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    let plots = scans(15, 0.0, 20_000, CODE);
    let (last, first) = plots.split_last().unwrap();
    for p in first {
        frame(&mut f, p.time_ns / NS + 1, &[*p], &[], &mut out);
    }
    let keys = live_keys(&f);
    assert_eq!(keys.len(), 1);
    let record = |f: &Fusion| format!("{:?}", f.split.as_ref().unwrap().table.get(&keys[0]));
    // An empty frame closes the plot's second before it arrives, 6 s after its time.
    frame(&mut f, last.time_ns / NS + 6, &[], &[], &mut out);
    let before = record(&f);
    let applied = fusion_stats(&f).plots_applied;
    frame(&mut f, last.time_ns / NS + 7, &[*last], &[], &mut out);
    let st = *fusion_stats(&f);
    assert_eq!((st.plots_applied, st.plots_reopened), (applied + 1, 1));
    assert_ne!(record(&f), before);
}

// ---- turns, and one second solved in several passes ------------------------------------

/// The aircraft of a scene, the address it reports and the code it squawks.
#[derive(Clone, Copy)]
struct Flyer {
    addr: u32,
    code: u16,
    /// Metres north of the first aircraft's path.
    dy: f64,
}

/// Speed, turn rate (radians a second) and whether the aircraft report by ADS-B.
#[derive(Clone, Copy)]
struct Scene {
    speed_mps: f64,
    turn: f64,
    reporting: bool,
    addressed_plots: bool,
}

/// Where `a` is at `t_s`, and its east and north speeds: straight east, or turning right from
/// there, from 40 km east and 20 km north of the radar.
fn flown(scene: Scene, a: Flyer, t_s: f64) -> (f64, f64, f64, f64) {
    let v = scene.speed_mps;
    let (x, y) = (40_000.0, 20_000.0 + a.dy);
    if scene.turn == 0.0 {
        return (x + v * t_s, y, v, 0.0);
    }
    let (sin, cos) = oa_math::sin_cos(scene.turn * t_s);
    let r = v / scene.turn;
    (x + r * sin, y + r * (cos - 1.0), v * cos, -v * sin)
}

/// A spread of values in `-1.0..1.0`, the same in every run.
fn noise(a: u64, b: u64) -> f64 {
    let x = a
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
    (x >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

/// What a run of a scene did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Outcome {
    applied: u64,
    wrong: u64,
    held: u64,
    unused: u64,
    started: u64,
    disagree: u64,
    mismatch: u64,
    tracks: u64,
}

/// Flies `flyers` for `seconds`, one radar with a scan every 4.8 s, each plot given to the fusion
/// `delay(flyer, scan)` milliseconds after its time (0: in the frame of its own second), the
/// ADS-B reports on time. Counts from the first plot after 30 s.
fn scene_run(
    scene: Scene,
    flyers: &[Flyer],
    seconds: i64,
    delay: &dyn Fn(u64, u64) -> i64,
) -> Outcome {
    let mut f = make_fusion(|c| c.log_assign = true);
    let mut out = output_new(1 << 18);
    let g = radar_geom(&super::tests::SITE);
    let mut plots: Vec<(i64, RadarPlot)> = Vec::new();
    for (i, a) in flyers.iter().enumerate() {
        for k in 1..seconds * 1_000 / 4_800 {
            let t_ns = k * super::tests::SITE.period_ns + i as i64 * 20_000_000;
            let (x, y, _, _) = flown(scene, *a, t_ns as f64 / 1e9);
            let (lat, lon) = lat_lon(x, y);
            let (rho, az) = polar_of(&g, lat, lon, 20_000.0 * FT_M);
            let mut p = plot_at(0.0, 0.0, NO_ADDR, a.code);
            p.time_ns = t_ns;
            p.range_m = rho + 30.0 * noise(k as u64, 3 * i as u64);
            p.az_deg = az + 0.07 * noise(k as u64, 3 * i as u64 + 1);
            p.label = a.addr;
            if scene.addressed_plots {
                p.addr = a.addr;
            }
            let ms = delay(i as u64, k as u64);
            let at = if ms == 0 {
                t_ns / NS
            } else {
                (t_ns + ms * 1_000_000 + NS - 1) / NS
            };
            plots.push((at, p));
        }
    }
    for second in 1..seconds {
        let due: Vec<RadarPlot> = plots
            .iter()
            .filter(|(at, _)| *at == second)
            .map(|(_, p)| *p)
            .collect();
        let adsb: Vec<Measurement> = flyers
            .iter()
            .filter(|_| scene.reporting)
            .map(|a| {
                let (x, y, ve, vn) = flown(scene, *a, second as f64);
                let (lat, lon) = lat_lon(x, y);
                let mut m = report(a.addr, second as f64, 0.0, 20_000, a.code);
                m.lat_e7 = (lat * 1e7).round() as i32;
                m.lon_e7 = (lon * 1e7).round() as i32;
                (m.vel_east_mps, m.vel_north_mps) = (ve as f32, vn as f32);
                m
            })
            .collect();
        frame(&mut f, second, &due, &adsb, &mut out);
    }
    let st = *fusion_stats(&f);
    // The key each aircraft's plots went to: its address, or for a radar-only aircraft the key
    // most of its plots went to.
    let log = fusion_assign_log(&f);
    let rows: Vec<(u32, u32)> = (0..log.key.len())
        .filter(|&i| log.t_ns[i] > 30 * NS)
        .map(|i| (log.label[i], log.key[i]))
        .collect();
    let wrong: u64 = flyers
        .iter()
        .map(|a| {
            let keys: Vec<u32> = rows.iter().filter(|r| r.0 == a.addr).map(|r| r.1).collect();
            let own = if scene.reporting {
                a.addr
            } else {
                keys.iter()
                    .copied()
                    .max_by_key(|k| keys.iter().filter(|x| *x == k).count())
                    .unwrap_or(0)
            };
            keys.iter().filter(|&&k| k != own).count() as u64
        })
        .sum();
    Outcome {
        applied: st.plots_applied,
        wrong,
        held: st.held,
        unused: st.plots_in - st.plots_applied - st.held,
        started: st.cand_confirmed,
        disagree: st.radar_disagree,
        mismatch: st.hard_mismatch,
        tracks: live_keys(&f).len() as u64,
    }
}

const NMI_M: f64 = 1_852.0;

// REQ: OA-TRK-088
#[test]
fn a_late_plot_of_a_turning_aircraft_does_as_well_as_the_same_plot_on_time() {
    let mut worse = Vec::new();
    for speed_kt in [250.0, 480.0] {
        for neighbour_nm in [0.0, 1.0, 3.0] {
            for addressed in [false, true] {
                let scene = Scene {
                    speed_mps: speed_kt * NMI_M / 3600.0,
                    turn: 3.0 * std::f64::consts::PI / 180.0,
                    reporting: true,
                    addressed_plots: addressed,
                };
                let mut flyers = vec![Flyer {
                    addr: ADDR,
                    code: CODE,
                    dy: 0.0,
                }];
                if neighbour_nm > 0.0 {
                    flyers.push(Flyer {
                        addr: OTHER,
                        code: CODE,
                        dy: neighbour_nm * NMI_M,
                    });
                }
                let on_time = scene_run(scene, &flyers, 120, &|_, _| 0);
                for age_ms in [2_500, 5_000, 9_000] {
                    let late = scene_run(scene, &flyers, 120, &|_, _| age_ms);
                    // The last plots have not arrived when the run ends.
                    let missing = 3 * flyers.len() as u64;
                    let fine = late.applied + missing >= on_time.applied
                        && late.wrong <= on_time.wrong
                        && late.disagree <= on_time.disagree
                        && late.mismatch <= on_time.mismatch
                        && late.started == on_time.started
                        && late.tracks == on_time.tracks;
                    if !fine {
                        worse.push(format!(
                            "{speed_kt} kt, neighbour {neighbour_nm} NM, addressed {addressed}, \
                             {age_ms} ms: on time {on_time:?}, late {late:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        worse.is_empty(),
        "{} worse:\n{}",
        worse.len(),
        worse.join("\n")
    );
}

// REQ: OA-TRK-088
#[test]
fn one_second_solved_in_several_passes_costs_nothing_against_on_time() {
    let mut worse = Vec::new();
    for apart_nm in [0.05, 0.1, 0.2, 0.35, 0.5, 1.0, 3.0] {
        for own_codes in [false, true] {
            for reporting in [true, false] {
                let scene = Scene {
                    speed_mps: 130.0,
                    turn: 0.0,
                    reporting,
                    addressed_plots: false,
                };
                let flyers = [
                    Flyer {
                        addr: ADDR,
                        code: CODE,
                        dy: 0.0,
                    },
                    Flyer {
                        addr: OTHER,
                        code: if own_codes { 0o1234 } else { CODE },
                        dy: apart_nm * NMI_M,
                    },
                ];
                let on_time = scene_run(scene, &flyers, 300, &|_, _| 0);
                // Both plots of a second late, each by its own delay of 0.3 to 2.5 s.
                let late = scene_run(scene, &flyers, 300, &|a, k| {
                    1_400 + (1_100.0 * noise(a + 7, k)) as i64
                });
                let row = |o: &Outcome| {
                    format!(
                        "applied {} wrong {} unused {} held {} started {} tracks {}",
                        o.applied, o.wrong, o.unused, o.held, o.started, o.tracks
                    )
                };
                println!(
                    "{apart_nm} NM own {own_codes} reporting {reporting}\n  on time {}\n  split   {}",
                    row(&on_time),
                    row(&late)
                );
                let missing = 4;
                let fine = late.applied + missing >= on_time.applied
                    && late.wrong <= on_time.wrong
                    && late.held <= on_time.held
                    && late.started == on_time.started
                    && late.tracks == on_time.tracks;
                // Closer than 0.35 NM the rows are printed and are a limit of OA-TRK-088: a pass
                // commits on one plot. At every spacing the split run has as many tracks.
                if (!fine && apart_nm >= 0.35) || late.tracks < on_time.tracks {
                    worse.push(format!(
                        "{apart_nm} NM, own codes {own_codes}, reporting {reporting}: on time \
                         {on_time:?}, late {late:?}"
                    ));
                }
            }
        }
    }
    assert!(
        worse.is_empty(),
        "{} worse:\n{}",
        worse.len(),
        worse.join("\n")
    );
}

/// Plots of one radar lost on time, with `n` aircraft in its coverage, spread all round or in one
/// sector of 22.5 degrees: (deferred, over the plots a second, offered).
fn capacity_run(n: usize, dense: bool) -> (u64, u64, u64) {
    let site = RadarSite {
        period_ns: 4_800_000_000,
        ..super::tests::SITE
    };
    let g = radar_geom(&site);
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 19,
            max_tracks: 12_288,
            ..crate::types::DEFAULT_CONFIG
        },
        &[site],
    );
    let mut cfg = fusion_config(tc);
    cfg.registration = false;
    let mut f = fusion_new_network(&cfg, &[site]).unwrap();
    let mut out = output_new(1 << 19);
    let frame_at = oa_geo::aeqd::frame_new(site.lat_deg, site.lon_deg);
    // Ranges from 20 to 100 km and azimuths by a low-discrepancy pair, so neighbours are as far
    // apart as the number allows; flight levels 2,000 ft apart.
    let place = |i: usize, t_s: f64| {
        let u = (i as f64 * 0.618_033_988_749_895).fract();
        let v = (i as f64 + 0.5) / n as f64;
        let az = if dense { 22.5 * u } else { 360.0 * u };
        let (near, far) = (20_000.0f64, 100_000.0f64);
        let range = (near * near + v * (far * far - near * near)).sqrt();
        let (sin, cos) = oa_math::sin_cos(az.to_radians());
        oa_geo::aeqd::unproject(&frame_at, range * sin + 100.0 * t_s, range * cos).unwrap()
    };
    let alt = |i: usize| 4_000 + 2_000 * (i % 15) as i32;
    let mut plots: Vec<RadarPlot> = Vec::new();
    for i in 0..n {
        let (lat, lon) = place(i, 0.0);
        let (_, az) = polar_of(&g, lat, lon, f64::from(alt(i)) * FT_M);
        // The plot's time in the scan is its azimuth.
        let phase = (az / 360.0 * site.period_ns as f64) as i64;
        for k in 1..6 {
            let t_ns = k * site.period_ns + phase;
            let (lat, lon) = place(i, t_ns as f64 / 1e9);
            let (rho, az) = polar_of(&g, lat, lon, f64::from(alt(i)) * FT_M);
            let mut p = plot_at(0.0, 0.0, NO_ADDR, CODE);
            (p.time_ns, p.range_m, p.az_deg, p.alt_ft) = (t_ns, rho, az, alt(i));
            plots.push(p);
        }
    }
    plots.sort_by_key(|p| p.time_ns);
    let mut next = 0;
    for second in 1..30 {
        output_clear(&mut out);
        for i in 0..n {
            let (lat, lon) = place(i, second as f64);
            let mut m = report(0xA0_0000 + i as u32, 0.0, 0.0, alt(i), NO_IDENT);
            m.toa_ns = second * NS;
            (m.lat_e7, m.lon_e7) = ((lat * 1e7).round() as i32, (lon * 1e7).round() as i32);
            fusion_adsb(&mut f, &m);
        }
        while let Some(p) = plots.get(next).filter(|p| p.time_ns < (second + 1) * NS) {
            fusion_plots(&mut f, 0, &[*p]);
            next += 1;
        }
        fusion_advance(&mut f, (second + 1) * NS, &mut out);
    }
    let st = fusion_stats(&f);
    (
        st.plots_decided_deferred,
        st.bucket_plot_overflow,
        st.plots_in,
    )
}

/// The aircraft in one radar's coverage at which the first plot is lost, all on time. Run with
/// `--release -- --ignored --nocapture`.
#[test]
#[ignore = "capacity measurement, release mode"]
fn aircraft_of_one_radar_at_which_the_first_plot_is_lost() {
    for dense in [false, true] {
        let (mut kept, mut lost) = (0, 8_000);
        for n in [100, 200, 400, 800, 1_600, 3_200, 6_400] {
            let r = capacity_run(n, dense);
            println!("dense {dense}, {n} aircraft: deferred, over the cap, offered {r:?}");
            if r.0 + r.1 == 0 {
                kept = n;
            } else {
                lost = n;
                break;
            }
        }
        while lost - kept > 16 {
            let mid = (kept + lost) / 2;
            let r = capacity_run(mid, dense);
            if r.0 + r.1 == 0 {
                kept = mid;
            } else {
                lost = mid;
            }
        }
        println!(
            "dense {dense}: none lost at {kept} aircraft, first lost by {lost}: {:?}",
            capacity_run(lost, dense)
        );
    }
}

/// A well-mixed value of the pair (the SplitMix64 finaliser).
fn mixed(a: u64, b: u64) -> u64 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_add(0x6A09_E667_F3BC_C909);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// What `radars` radars at one place, spread over the antenna period, make of one aircraft that
/// flies 60 s straight, turns at 3 degrees a second for 30 s and flies 30 s straight, with each
/// plot `latency` milliseconds late (the range of it). The first radar alone makes the track;
/// the others begin at 20 s. Returns the plots applied, superseded and
/// lost, and the root mean square position error at each frame from 30 s on, metres.
fn many_radars_on_one_aircraft(radars: usize, latency: Option<(u64, u64)>) -> (u64, u64, u64, f64) {
    let sites: Vec<RadarSite> = (0..radars)
        .map(|i| RadarSite {
            sensor: 1 + i as u16,
            ..super::tests::SITE
        })
        .collect();
    let tc = fusion_tracker_config(
        &TrackerConfig {
            out_capacity: 1 << 18,
            ..DEFAULT_CONFIG
        },
        &sites,
    );
    let mut c = fusion_config(tc);
    c.registration = false;
    // As the session builds it, for more radars than the plain profile takes.
    let mut f = fusion_new_network(&c, &sites).unwrap();
    let mut out = output_new(1 << 18);
    let truth = |t: f64| {
        let (v, w) = (100.0, 3.0f64.to_radians());
        let turn = (t - 60.0).clamp(0.0, 30.0);
        let (sin, cos) = oa_math::sin_cos(w * turn);
        let after = (t - 90.0).max(0.0);
        (
            40_000.0 + v * t.min(60.0) + v / w * sin + v * cos * after,
            20_000.0 + v / w * (1.0 - cos) + v * sin * after,
        )
    };
    let normal = |a: u64, b: u64| {
        let sum: f64 = (0..4)
            .map(|k| (mixed(a, b * 4 + k) % 1_000_000) as f64 / 1e6)
            .sum();
        (sum - 2.0) * 3.0f64.sqrt()
    };
    let g = radar_geom(&super::tests::SITE);
    // (arrival, radar, plot)
    let mut feed = Vec::new();
    for r in 0..radars {
        let period = super::tests::SITE.period_ns as f64 / 1e9;
        for k in 0..25u64 {
            let t = 0.5 + period * (k as f64 + r as f64 / radars as f64);
            if r > 0 && t < 20.0 {
                continue;
            }
            let (x, y) = truth(t);
            let (lat, lon) = lat_lon(x, y);
            let (rho, az) = polar_of(&g, lat, lon, 20_000.0 * FT_M);
            let at = (t * 1e9).round() as i64;
            let delay = latency.map_or(0, |(lo, hi)| {
                (lo + mixed(1_000 + r as u64, k) % (hi - lo)) as i64 * 1_000_000
            });
            feed.push((
                at + delay,
                r,
                RadarPlot {
                    time_ns: at,
                    range_m: rho + 70.0 * normal(r as u64, k),
                    az_deg: az + 0.08 * normal(500 + r as u64, k),
                    alt_ft: 20_000,
                    addr: NO_ADDR,
                    label: NO_ADDR,
                    mode_a: CODE,
                    primary_only: false,
                },
            ));
        }
    }
    feed.sort_by_key(|&(arrival, r, _)| (arrival, r));
    let (mut next, mut sum, mut n) = (0, 0.0, 0u32);
    for second in 0..119i64 {
        let end = (second + 1) * NS;
        while let Some(&(arrival, r, plot)) = feed.get(next).filter(|p| p.0 < end) {
            let _ = arrival;
            fusion_plots(&mut f, r, &[plot]);
            next += 1;
        }
        fusion_advance(&mut f, end, &mut out);
        if second < 30 {
            continue;
        }
        let (x, y) = truth(end as f64 / 1e9);
        let (lat, lon) = lat_lon(x, y);
        // The nearest of the radar tracks: the one that stands for the aircraft.
        let nearest = fusion_radar_tracks(&f)
            .iter()
            .filter_map(|t| tracker_predict_checked(&f.tracker, t.key, end).ok())
            .map(|(row, _, _)| {
                let dn = (f64::from(row.lat_e7) / 1e7 - lat) * 111_320.0;
                let de = (f64::from(row.lon_e7) / 1e7 - lon) * 111_320.0 * 0.743;
                dn * dn + de * de
            })
            .fold(f64::INFINITY, f64::min);
        if nearest.is_finite() {
            sum += nearest;
            n += 1;
        }
    }
    let st = fusion_stats(&f);
    (
        st.plots_applied,
        st.plots_superseded,
        st.plots_lost_radar.0.iter().sum(),
        (sum / f64::from(n.max(1))).sqrt(),
    )
}

// However many radars see one aircraft, a plot the history has passed by is superseded and is no
// loss.
// REQ: OA-TRK-088
#[test]
fn plots_older_than_a_full_history_are_superseded_and_not_lost() {
    let (_, superseded, lost, _) = many_radars_on_one_aircraft(24, Some((300, 4_500)));
    assert!(superseded > 0, "{superseded}");
    assert_eq!(lost, 0);
}

// The figures of OA-TRK-088: used, superseded and lost, and the position error late and on time.
#[test]
#[ignore = "measurement"]
fn late_plots_of_many_radars_figures() {
    eprintln!("ENTRY {} bytes", core::mem::size_of::<Measurement>());
    for radars in [2, 4, 8, 16, 24] {
        let on = many_radars_on_one_aircraft(radars, None);
        for latency in [(300, 800), (1_000, 1_500), (2_000, 2_500), (300, 2_500)] {
            let late = many_radars_on_one_aircraft(radars, Some(latency));
            eprintln!(
                "RADARS {radars} latency {latency:?}: on time used {} superseded {} lost {} rms {:.1}; late used {} superseded {} lost {} rms {:.1}",
                on.0, on.1, on.2, on.3, late.0, late.1, late.2, late.3
            );
        }
    }
}

// At a full queue a report that comes in takes the place of the oldest one waiting for work: the
// new ones all stay, the newest of the waiting ones stay longest, and an emergency code keeps its
// place. A report older than those waiting displaces none of them.
// REQ: OA-TRK-088
#[test]
fn at_a_full_queue_new_reports_go_before_waiting_ones() {
    let other = |t: f64, code| report(OTHER, t, 5_000.0, 20_000, code);
    let full = || {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
        f.late_work_max = 0;
        let late: Vec<Measurement> = (15..20)
            .map(|t| other(f64::from(t), if t == 15 { 0o7700 } else { NO_IDENT }))
            .collect();
        frame(&mut f, 21, &[], &late, &mut out);
        assert_eq!(f.pend_adsb.len(), 5);
        f.pending_max = 8;
        f
    };
    let times = |f: &Fusion| {
        let mut t: Vec<i64> = f.pend_adsb.iter().map(|m| m.toa_ns / NS).collect();
        t.sort_unstable();
        t
    };
    let mut f = full();
    for i in 0..6 {
        let m = report(ADDR + i, 22.0, 20_000.0 * f64::from(i), 20_000, NO_IDENT);
        fusion_adsb(&mut f, &m);
    }
    assert_eq!(times(&f), [15, 19, 22, 22, 22, 22, 22, 22]);
    let st = fusion_stats(&f);
    assert_eq!((st.pending_overflow, st.pending_displaced), (3, 3));
    // The seventh takes the last ordinary one, and then the rotation decides.
    for i in 6..8 {
        let m = report(ADDR + i, 22.0, 20_000.0 * f64::from(i), 20_000, NO_IDENT);
        fusion_adsb(&mut f, &m);
    }
    assert_eq!(times(&f), [15, 22, 22, 22, 22, 22, 22, 22]);
    assert_eq!(f.waiting_adsb, (5, 5));
    let mut f = full();
    for t in [22.0, 22.1, 22.2, 14.0] {
        fusion_adsb(&mut f, &other(t, NO_IDENT));
    }
    // The rotation begins at the first place, which it leaves for its code.
    assert_eq!(times(&f), [14, 15, 17, 18, 19, 22, 22, 22]);
    assert_eq!(f.waiting_adsb, (0, 5));
}

// The same for plots, and the loss is the radar's whose plot it was.
// REQ: OA-TRK-088
#[test]
fn at_a_full_queue_new_plots_go_before_waiting_ones() {
    let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
    f.late_work_max = 0;
    // One of a second still open comes first in the queue, where the rotation begins.
    let late: Vec<RadarPlot> = std::iter::once(22.2)
        .chain((15..20).map(f64::from))
        .map(|t| plot_at(t, 0.0, ADDR, CODE))
        .collect();
    frame(&mut f, 21, &late, &[], &mut out);
    f.pending_max = 6;
    let new = [
        plot_at(22.0, 0.0, ADDR, CODE),
        plot_at(22.5, 9_000.0, OTHER, CODE),
    ];
    fusion_plots(&mut f, 0, &new);
    let mut times: Vec<i64> = f.pend_plots.iter().map(|p| p.plot.time_ns / NS).collect();
    times.sort_unstable();
    assert_eq!(times, [17, 18, 19, 22, 22, 22]);
    let st = fusion_stats(&f);
    assert_eq!((st.pending_plot_displaced, st.plots_lost_radar[0]), (2, 2));
}

// A repeat of a processed plot with its address, altitude or code put right is not an exact copy:
// one no track took the first time is used, one a track took goes to that track, and one that says all
// the same is still left out.
// REQ: OA-TRK-088
#[test]
fn a_repeat_with_another_address_altitude_or_code_is_not_a_copy() {
    let right = plot_at(20.4, 0.0, ADDR, CODE);
    let height = plot_at(20.4, 0.0, ADDR, CODE).alt_ft + 100;
    for (first, applied) in [
        (right, 0),
        (
            RadarPlot {
                addr: OTHER,
                ..right
            },
            1,
        ),
        (
            RadarPlot {
                alt_ft: height,
                ..right
            },
            0,
        ),
        (
            RadarPlot {
                mode_a: 0o7700,
                ..right
            },
            0,
        ),
    ] {
        let (mut f, mut out) = tracked(&[(ADDR, 0.0)], 20);
        frame(&mut f, 21, &[first], &[], &mut out);
        let before = *fusion_stats(&f);
        frame(&mut f, 22, &[right], &[], &mut out);
        let st = *fusion_stats(&f);
        let copies =
            u64::from(first.addr == ADDR && first.alt_ft == right.alt_ft && first.mode_a == CODE);
        assert_eq!(st.plots_duplicate, copies, "{first:?}");
        assert_eq!(
            st.plots_applied - before.plots_applied,
            applied,
            "{first:?}"
        );
        assert_eq!(st.plots_repeated, 1 - copies - applied, "{first:?}");
        assert_eq!((st.plots_second_of_scan, st.plots_lost_radar[0]), (0, 0));
        assert_eq!(fusion_plots_unaccounted(&f), 0);
    }
}

/// An aircraft without ADS-B whose every plot is sent again with a code the first did not have: both
/// in their own second, or (`late`) two and three seconds after it. The candidates confirmed and
/// the most tracks live at once.
fn repeats_with_a_code(late: bool) -> (u64, usize) {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    let mut most = 0;
    for s in 1..=70_i64 {
        let mut now = Vec::new();
        for scan in 0..14 {
            let t = 1.7 + 4.8 * f64::from(scan);
            let first = plot_at(t, 0.0, NO_ADDR, crate::radar::NONE_CODE);
            let again = plot_at(t, 0.0, NO_ADDR, 0o7700);
            let at = first.time_ns / NS;
            let wait = i64::from(late);
            if at + 2 * wait == s {
                now.push(first);
            }
            if at + 3 * wait == s {
                now.push(again);
            }
        }
        frame(&mut f, s, &now, &[], &mut out);
        most = most.max(live_keys(&f).len());
    }
    let st = fusion_stats(&f);
    println!(
        "REPEATS late {late}: confirmed {} most {most} {st:?}",
        st.cand_confirmed
    );
    (st.cand_confirmed, most)
}

// A radar that sends its plots again with a code makes no more tracks late than on time.
// REQ: OA-TRK-088
#[test]
fn repeats_with_a_corrected_code_make_no_more_tracks_late_than_on_time() {
    let (on, late) = (repeats_with_a_code(false), repeats_with_a_code(true));
    assert!(late.1 <= on.1, "on time {on:?} late {late:?}");
}

/// What a radar says of an aircraft in a plot: the Mode S address, the altitude and the code.
type Said = (u32, i32, u16);

/// [`sent_after`] with both in the plot's own second, or (`late`) the first in its own and the second two
/// seconds later.
fn sent_twice(said: (Said, Said), late: bool, adsb: bool) -> (Vec<(u16, u8, i32)>, FusionStats) {
    sent_after(said, (0, 2 * i64::from(late)), adsb)
}

/// An aircraft that `adsb` reports each second or not, and a radar that sends each plot of its scans
/// twice, saying `first` and then `again` of the aircraft, from the third scan on, so many seconds after
/// the plot's own (`waits`). After each frame a repeat came in, gives the code the aircraft's one track
/// holds with its conflict level, and its altitude; and the counts at the end.
fn sent_after(
    (first, again): (Said, Said),
    waits: (i64, i64),
    adsb: bool,
) -> (Vec<(u16, u8, i32)>, FusionStats) {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    let mut after = Vec::new();
    for s in 1..=70_i64 {
        let (mut now, mut repeated) = (Vec::new(), false);
        for scan in 0..14 {
            let t = 1.7 + 4.8 * f64::from(scan);
            let plot = |(addr, alt_ft, code): Said| RadarPlot {
                alt_ft,
                ..plot_at(t, 0.0, addr, code)
            };
            let at = plot(first).time_ns / NS;
            if at + waits.0 == s {
                now.push(plot(first));
            }
            if scan >= 3 && at + waits.1 == s {
                now.push(plot(again));
                repeated = true;
            }
        }
        let reports = if adsb {
            vec![report(ADDR, s as f64, 0.0, 20_000, NO_IDENT)]
        } else {
            Vec::new()
        };
        frame(&mut f, s, &now, &reports, &mut out);
        if repeated {
            let keys = live_keys(&f);
            let st = fusion_stats(&f);
            assert_eq!(
                keys.len(),
                1,
                "{first:?} {again:?} {waits:?}, second {s}: {keys:x?} {st:?}"
            );
            let (code, level, _) =
                crate::shell::tracker::tracker_held_ident(&f.tracker, keys[0]).unwrap();
            let (row, _, _) =
                crate::shell::tracker::tracker_predict_checked(&f.tracker, keys[0], (s + 1) * NS)
                    .unwrap();
            let height = if row.flags & O_HAS_ALT == 0 {
                NONE_I32
            } else {
                (row.alt_ft / 100.0).round() as i32 * 100
            };
            after.push((code, level, height));
        }
    }
    assert_eq!(fusion_plots_unaccounted(&f), 0);
    (after, *fusion_stats(&f))
}

// A plot sent again with a code the first did not have gives it to the track in the frame it comes
// in, every scan, whether both are on time or the second is late, with an address or without; the
// position is updated once a scan and the radar has lost nothing.
// REQ: OA-TRK-088
#[test]
fn a_repeat_gives_its_emergency_code_to_the_track_in_the_same_frame() {
    let none = crate::radar::NONE_CODE;
    let mut wrong = Vec::new();
    for code in [0o7500, 0o7600, 0o7700] {
        for (first, again) in [(none, code), (code, none), (CODE, code), (code, CODE)] {
            for (late, addr, adsb) in [
                (false, NO_ADDR, true),
                (false, ADDR, true),
                (true, NO_ADDR, true),
                (true, ADDR, true),
                (false, NO_ADDR, false),
                (true, NO_ADDR, false),
                (true, ADDR, false),
            ] {
                let said = ((addr, 20_000, first), (addr, 20_000, again));
                let (after, st) = sent_twice(said, late, adsb);
                let shows = |&(held, level, _): &(u16, u8, i32)| {
                    held == code || level == crate::types::ident_conflict_level(code)
                };
                let text = format!(
                    "{first:o} then {again:o}, late {late}, addr {addr:x}, ADS-B {adsb}: \
                     {} of {} show it, applied {} lost {} confirmed {}",
                    after.iter().filter(|a| shows(a)).count(),
                    after.len(),
                    st.plots_applied,
                    st.plots_lost_radar[0],
                    st.cand_confirmed,
                );
                println!("REPEAT {text}");
                // As many as when the second plot is a late copy of the first, which is left out.
                let (_, once) = sent_twice((said.0, said.0), true, adsb);
                assert!(once.plots_applied >= 11 && once.plots_repeated == 0);
                if !after.iter().all(shows)
                    || (st.plots_applied, st.plots_lost_radar[0]) != (once.plots_applied, 0)
                {
                    wrong.push(text);
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// The altitude of a repeat reaches the track too, in the same frame, and the
// position is the one the first plot gave: every scan's track is where it is without the repeats.
// REQ: OA-TRK-088
#[test]
fn a_repeat_gives_its_altitude_to_the_track() {
    let none = crate::radar::NONE_CODE;
    for late in [false, true] {
        // Without the repeat (a late copy is left out) the track has the wrong altitude.
        let said = (NO_ADDR, 20_100, none);
        let (wrong, once) = sent_twice((said, said), true, false);
        assert!(wrong.iter().all(|a| a.2 == 20_100), "{wrong:?}");
        let (after, st) = sent_twice((said, (NO_ADDR, 20_000, none)), late, false);
        // The first three scans had no repeat, so the altitude comes down from there.
        assert!(
            after[6..].iter().all(|a| a.2 == 20_000),
            "late {late}: {after:?}"
        );
        let applied = (st.plots_applied, st.plots_lost_radar[0]);
        assert_eq!(applied, (once.plots_applied, 0), "late {late}");
    }
}

/// When the first plot and its repeat come in, seconds after the plot: both in the open second, both late
/// in one frame, one of each, and late in two frames.
const WAITS: [(i64, i64); 4] = [(0, 0), (2, 2), (0, 2), (1, 3)];

// Of a plot and its correction the later word stands, lower or higher, whether both are late in one
// frame, both in the open second or one of each, and with a first plot that gave no address.
// REQ: OA-TRK-088
#[test]
fn the_later_word_of_a_plot_sent_twice_stands() {
    let none = crate::radar::NONE_CODE;
    let mut wrong = Vec::new();
    for waits in WAITS {
        for (first, again) in [
            ((NO_ADDR, 20_100, CODE), (NO_ADDR, 20_000, CODE)),
            ((NO_ADDR, 19_900, CODE), (NO_ADDR, 20_000, CODE)),
            ((NO_ADDR, 20_100, CODE), (ADDR, 20_000, CODE)),
            ((NO_ADDR, 19_900, none), (ADDR, 20_000, CODE)),
            ((NO_ADDR, 20_000, CODE + 1), (NO_ADDR, 20_000, CODE)),
            ((NO_ADDR, 20_000, CODE - 1), (NO_ADDR, 20_000, CODE)),
            ((NO_ADDR, 20_000, CODE + 1), (ADDR, 20_000, CODE)),
            ((ADDR, 20_100, CODE - 1), (ADDR, 20_000, CODE)),
        ] {
            // With no ADS-B the altitude is the plots' alone; it takes the first scans to come to it.
            for (adsb, from) in [(true, 4), (false, 6)] {
                if !adsb && again.0 != NO_ADDR {
                    continue;
                }
                let copy = (waits.0, waits.0 + 2);
                let (_, once) = sent_after((first, first), copy, adsb);
                let (after, st) = sent_after((first, again), waits, adsb);
                let stands = after[from..].iter().all(|a| (a.0, a.2) == (CODE, 20_000));
                if !stands || st.plots_applied != once.plots_applied || st.plots_repeated != 11 {
                    let (applied, repeated) = (st.plots_applied, st.plots_repeated);
                    wrong.push(format!(
                        "{waits:?} {first:?} {again:?} ADS-B {adsb}: applied {applied} of {}, \
                         repeated {repeated}, {after:?}",
                        once.plots_applied
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// An aircraft that reports 20,000 ft each second, and one plot of it said three times, `waits` seconds
/// after its time, with the altitudes `says` and the address in the word `named` or in none. The code and
/// altitude of the plot in the track's history, and the plots applied and repeated.
fn three_words(waits: [i64; 3], says: [i32; 3], named: usize) -> (Option<(u16, i32)>, (u64, u64)) {
    let mut f = make_fusion(|_| {});
    let mut out = output_new(1 << 18);
    let word = |w: usize| RadarPlot {
        alt_ft: says[w],
        addr: if w == named { ADDR } else { NO_ADDR },
        ..plot_at(20.5, 0.0, NO_ADDR, CODE)
    };
    for s in 1..=24_i64 {
        let now: Vec<_> = (0..3).filter(|&w| 20 + waits[w] == s).map(word).collect();
        let reports = [report(ADDR, s as f64, 0.0, 20_000, NO_IDENT)];
        frame(&mut f, s, &now, &reports, &mut out);
    }
    assert_eq!(fusion_plots_unaccounted(&f), 0);
    let sensor = f.sites[0].sensor;
    let held = tracker_report_said(&f.tracker, ADDR, word(0).time_ns, sensor);
    let st = fusion_stats(&f);
    (held, (st.plots_applied, st.plots_repeated))
}

// Of three words about one plot the last stands, whichever of them come together, on time or late, with an
// address in the first, the second, the third or none; the report the track holds says it. Also where the
// first is 200 ft off, so that no track takes it, and the second, which names the aircraft, is the plot.
// REQ: OA-TRK-088
#[test]
fn the_last_of_three_words_about_a_plot_stands() {
    let mut wrong = Vec::new();
    for waits in [[0, 0, 0], [2, 2, 2], [0, 2, 2], [0, 0, 2], [1, 3, 4]] {
        for named in 0..=3 {
            for says in [
                [19_900, 20_000, 20_100],
                [20_100, 20_000, 19_900],
                [20_000, 20_100, 19_900],
            ] {
                let got = three_words(waits, says, named);
                if got != (Some((CODE, says[2])), (1, 2)) {
                    wrong.push(format!("{waits:?} named {named} {says:?}: {got:?}"));
                }
            }
        }
    }
    for waits in [[0, 0, 0], [2, 2, 2]] {
        let says = [20_200, 20_000, 20_100];
        let got = three_words(waits, says, 1);
        if got != (Some((CODE, says[2])), (1, 1)) {
            wrong.push(format!("{waits:?} {says:?}: {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A radar-only aircraft of 11 scans, whose plots the radar sends again as `again` says: the scan, the
/// seconds after the plot, what it says. `other` reports each second 10 km north or not. The fusion after
/// `seconds`.
fn sent_again(again: &[(i64, i64, Said)], other: Option<u32>, seconds: i64) -> Fusion {
    let mut f = make_fusion(|_| {});
    fusion_set_addr_adopt(&mut f, true);
    let mut out = output_new(1 << 18);
    for s in 1..=seconds {
        let mut now = Vec::new();
        for scan in 0..11 {
            let t = 1.7 + 4.8 * scan as f64;
            let first = plot_at(t, 0.0, NO_ADDR, CODE);
            if first.time_ns / NS == s {
                now.push(first);
            }
            for &(of, wait, (addr, alt_ft, code)) in again {
                if of == scan && first.time_ns / NS + wait == s {
                    now.push(RadarPlot {
                        alt_ft,
                        ..plot_at(t, 0.0, addr, code)
                    });
                }
            }
        }
        let reports: Vec<_> = other
            .map(|addr| report(addr, s as f64, 10_000.0, 20_000, NO_IDENT))
            .into_iter()
            .collect();
        frame(&mut f, s, &now, &reports, &mut out);
    }
    assert_eq!(fusion_plots_unaccounted(&f), 0);
    f
}

// A radar-born track takes the address of its repeats when two scans in a row name it: not on one, not
// when another comes between, not address 0, and not one another track has. A repeat of a plot the track
// took before it was renamed still reaches it.
// REQ: OA-TRK-088, OA-TRK-443
#[test]
fn a_track_takes_the_address_two_scans_of_repeats_give() {
    let says = |addr| (addr, 20_000, CODE);
    for wait in [0, 2] {
        let on = |scans: &[(i64, u32)]| -> Vec<(i64, i64, Said)> {
            scans.iter().map(|&(s, a)| (s, wait, says(a))).collect()
        };
        let named = |scans: &[(i64, u32)]| live_keys(&sent_again(&on(scans), None, 58));
        assert_eq!(named(&[(5, ADDR), (6, ADDR)]), [ADDR], "{wait}");
        assert_eq!(named(&[(5, ADDR), (7, ADDR), (8, ADDR)]), [ADDR], "{wait}");
        for scans in [
            vec![(5, ADDR)],
            vec![(5, ADDR), (6, OTHER), (7, ADDR)],
            vec![(5, 0), (6, 0), (7, 0)],
        ] {
            let keys = named(&scans);
            assert!(
                keys.len() == 1 && keys[0] >= KEY_RADAR_BASE,
                "{scans:x?}: {keys:x?}"
            );
        }
        // One plot sent again twice is one scan.
        let mut twice = on(&[(5, ADDR)]);
        twice.push((5, wait + 1, (ADDR, 20_100, CODE)));
        let keys = live_keys(&sent_again(&twice, None, 58));
        assert!(
            keys.len() == 1 && keys[0] >= KEY_RADAR_BASE,
            "{wait}: {keys:x?}"
        );
        // Another track has the address: the repeat is a plot of its own, and moves neither.
        let f = sent_again(&on(&[(5, ADDR), (6, ADDR)]), Some(ADDR), 58);
        let keys = live_keys(&f);
        assert!(keys.len() == 2 && keys.contains(&ADDR), "{keys:x?}");
        assert_eq!(fusion_stats(&f).plots_repeated, 0, "{wait}");
        assert_eq!(fusion_last_plot_ns(&f, ADDR, 0), None);
        // The plot of scan 6 again, after the track has the address.
        let mut late = on(&[(5, ADDR), (6, ADDR)]);
        late.push((6, 4, (NO_ADDR, 20_000, 0o7700)));
        let f = sent_again(&late, None, 34);
        assert_eq!(live_keys(&f), [ADDR], "{wait}");
        assert_eq!(fusion_stats(&f).plots_repeated, 3, "{wait}");
        let said = crate::shell::tracker::tracker_held_ident(&f.tracker, ADDR).unwrap();
        assert!(said.0 == 0o7700 || said.1 == crate::types::ident_conflict_level(0o7700));
    }
}

// Two plots of one place whose altitude and discrete code both differ are of two aircraft, on time and
// late, and each has its track; with one code, or a code that is not discrete, the second corrects the
// first.
// REQ: OA-TRK-088
#[test]
fn two_plots_at_one_place_with_other_altitude_and_code_are_two_aircraft() {
    for waits in WAITS {
        for (code, want) in [(CODE + 1, 2), (CODE, 1), (0o1200, 1)] {
            let mut f = make_fusion(|_| {});
            let mut out = output_new(1 << 18);
            for s in 1..=70_i64 {
                let mut now = Vec::new();
                for scan in 0..14 {
                    let p = plot_at(1.7 + 4.8 * f64::from(scan), 0.0, NO_ADDR, CODE);
                    let other = RadarPlot {
                        alt_ft: 25_000,
                        mode_a: code,
                        ..p
                    };
                    if p.time_ns / NS + waits.0 == s {
                        now.push(p);
                    }
                    if p.time_ns / NS + waits.1 == s {
                        now.push(other);
                    }
                }
                frame(&mut f, s, &now, &[], &mut out);
            }
            let keys = live_keys(&f);
            let st = fusion_stats(&f);
            assert_eq!(keys.len(), want, "{waits:?} {code:o}: {keys:?} {st:?}");
            assert_eq!(st.plots_repeated == 0, want == 2, "{waits:?} {code:o}");
            assert_eq!(fusion_plots_unaccounted(&f), 0);
        }
    }
}

// The position of the track with repeats is bit for bit the one without them.
// REQ: OA-TRK-088
#[test]
fn a_repeat_moves_no_position() {
    let run = |again: Option<Said>| {
        let mut f = make_fusion(|_| {});
        let mut out = output_new(1 << 18);
        for s in 1..=60_i64 {
            let mut now = Vec::new();
            for scan in 0..12 {
                let t = 1.7 + 4.8 * f64::from(scan);
                let first = plot_at(t, 0.0, NO_ADDR, CODE);
                if first.time_ns / NS == s {
                    now.push(first);
                }
                if first.time_ns / NS + 2 == s && scan > 3 {
                    now.extend(again.map(|(addr, alt_ft, code)| RadarPlot {
                        alt_ft,
                        ..plot_at(t, 0.0, addr, code)
                    }));
                }
            }
            frame(&mut f, s, &now, &[], &mut out);
        }
        let ticks: Vec<(i64, i32, i32)> = (0..out.t_ns.len())
            .filter(|&i| out.flags[i] & crate::types::O_TICK != 0)
            .map(|i| (out.t_ns[i], out.lat_e7[i], out.lon_e7[i]))
            .collect();
        (ticks, fusion_stats(&f).plots_repeated)
    };
    let (alone, none) = run(None);
    assert!(alone.len() > 30 && none == 0);
    for said in [(NO_ADDR, 20_000, 0o7700), (NO_ADDR, 20_100, CODE)] {
        let (with, repeated) = run(Some(said));
        assert_eq!(repeated, 8, "{said:?}");
        assert_eq!(with, alone, "{said:?}");
    }
}
