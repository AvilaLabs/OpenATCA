//! When the safety nets take a track of the radar fusion as coasting (OA-REG-098).

use super::*;

/// Two aircraft head-on, 84 s from each other at 1 s, `apart_ft` apart in height, and a third far
/// off that reports to the end, so that the clock of the tracker runs on. The two are reported by
/// ADS-B to `adsb_to` and seen by both radars to `radar_to`. The second of the first alert.
fn first_alert(mut s: Surveillance, apart_ft: i32, (adsb_to, radar_to): (i64, i64)) -> Option<i64> {
    const PAIR: [(u32, f64, f64); 2] = [(0x111111, -0.2, 1.0), (0x222222, 0.2, -1.0)];
    let heights = [10_000, 10_000 + apart_ft];
    let sites = sites();
    let mut rows: Vec<RadarRow> = Vec::new();
    if surveillance_radar(&s).is_some() {
        for ((_, dlon, east), height) in PAIR.iter().zip(heights) {
            let raw = i16::try_from(height / 25).unwrap();
            let one = [(0.0, *dlon, *east)];
            rows.extend(plots_at(&sites, radar_to, &one, [None, None], raw));
        }
        rows.sort_by_key(|row| row.receipt_ns);
    }
    let mut next = 0;
    for second in 1..=60 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        for ((address, dlon, east), height) in PAIR.iter().zip(heights) {
            if second > adsb_to {
                continue;
            }
            let (lat, lon) = at(second as f64, 0.0, *dlon);
            let lon = lon + (east - 1.0) * DEG_LON_PER_S * (second as f64 - 1.0);
            let speed = (east * SPEED_MPS * 1000.0) as i32;
            let mut event = adsb_event(second, *address, (lat, lon), speed);
            if let EventKind::Position { altitude_ft, .. } = &mut event.kind {
                *altitude_ft = Some(height);
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let far = at(second as f64, 0.8, 0.0);
        let far = adsb_event(second, 0x333333, far, (SPEED_MPS * 1000.0) as i32);
        surveillance_event(&mut s, &far).expect("position");
        let frame = surveillance_finish(&mut s, None).expect("frame");
        if !frame.ca_open.is_empty() {
            return Some(second);
        }
    }
    None
}

// Derivation: the pair is over the vertical limit of 300 ft by up to 250 ft, inside the 100 ft that
// each of two coasting tracks adds and what a level altitude may have moved since. Its reports stop
// at 20 s. The tracks coast once they are more than 3 s old, at 24 s, and the alert is of that second
// with radar as without, whether the radars saw the pair up to 16 s or never.
// REQ: OA-REG-098
#[test]
fn with_radar_a_pair_whose_reports_stop_is_alerted_as_soon_as_without() {
    for apart_ft in [400, 500, 550] {
        let plain = first_alert(new_surveillance(), apart_ft, (20, 0));
        assert_eq!(plain, Some(24), "{apart_ft} ft");
        for radar_to in [0, 15] {
            let fused = first_alert(radar_session(false), apart_ft, (20, radar_to));
            assert_eq!(fused, plain, "{apart_ft} ft, radar to {radar_to} s");
        }
    }
}

/// The seconds in which the safety nets take the one track of the session as coasting, of an
/// aircraft that ADS-B reports in the seconds of `adsb` and the radars see at `rows`.
fn coasting(
    mut s: Surveillance,
    seconds: i64,
    adsb: impl Fn(i64) -> bool,
    rows: &[RadarRow],
) -> Vec<i64> {
    let (mut next, mut out) = (0, Vec::new());
    for second in 1..=seconds {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        let end = rows.iter().take_while(|r| r.receipt_ns <= t).count();
        surveillance_offer_radar(&mut s, &rows[next..end]);
        next = end;
        if adsb(second) {
            surveillance_event(&mut s, &calling(second, 0.0, None)).expect("position");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame");
        assert!(frame.tracks.len() <= 1, "{second} s: {:?}", keys(&frame));
        if let (Some(track), Some(flags)) = (frame.tracks.first(), frame.flags.first()) {
            if coasting_by_report_age(&s, track.address, t, *flags) {
                out.push(second);
            }
        }
    }
    assert_eq!(next, rows.len());
    assert!(!out.is_empty(), "the track coasts in the end");
    out
}

/// The session with one radar of the given scan period.
fn one_radar(mut s: Surveillance, period_ms: i64) -> (RadarSites, Surveillance) {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t{}\t200\t0.000\t0.00000\n",
        period_ms as f64 / 1_000.0
    );
    let sites = parse_sites(text.as_bytes()).expect("site table");
    let options = RadarFusionOptions {
        registration: false,
    };
    surveillance_attach_radar(&mut s, &sites, [7; 32], options).expect("attach radar");
    (sites, s)
}

// Derivation: one radar sees the aircraft at every scan and no ADS-B does. The age of the last plot
// is up to a scan and the track does not coast; 3 scans after the last plot it does. The frames are
// at whole seconds, so it coasts from the first one past that.
// REQ: OA-REG-098
#[test]
fn a_track_that_only_radar_sees_does_not_coast_between_scans() {
    for (period_ms, last_scan) in [(4_800, 20), (12_000, 9)] {
        let (sites, s) = one_radar(new_surveillance(), period_ms);
        let rows: Vec<RadarRow> = (0..=last_scan)
            .map(|scan| {
                let ms = 1_000 + scan * period_ms;
                let seen = at(ms as f64 / 1_000.0, 0.0, 0.0);
                plot_row_at(&sites, 0, ms * 1_000_000, seen, None, 400)
            })
            .collect();
        let coasts_after_ms = 1_000 + (last_scan + 3) * period_ms;
        let first = coasts_after_ms / 1_000 + 1;
        assert_eq!(
            coasting(s, first + 1, |_| false, &rows),
            [first, first + 1],
            "{period_ms} ms"
        );
    }
}

// Derivation: ADS-B stops at 20 s and the radars go on, at 21, 26, 31 s and so on to 61 s. At the
// plot of 21 s the ADS-B is 1 s old and one is due each second, so the track coasts from 25 s, 3 s
// on, to the plot of 26 s. By then ADS-B has been away for more than 3 s and the radars' scans of
// 5 s count: the next coasting is 15 s after the last plot.
// REQ: OA-REG-098
#[test]
fn a_track_that_goes_from_ads_b_to_radar_coasts_once_and_then_by_its_scans() {
    let rows = plots(&sites(), 61, &[(0.0, 0.0, 1.0)], [None, None]);
    let coasted = coasting(radar_session(false), 78, |t| t <= 20, &rows);
    assert_eq!(coasted, [25, 77, 78]);
}

// Derivation: the ADS-B of the pair stops at 20 s and the radars see it to the end, at 21 s and 26 s. It
// is 400 ft apart, over the limit but for the allowance, so its alert comes in the second in which the
// tracks coast, 25 s. Seen by both to the end it has none.
// REQ: OA-REG-098
#[test]
fn with_radar_a_pair_whose_ads_b_stops_is_alerted_while_the_radars_go_on() {
    assert_eq!(first_alert(radar_session(false), 400, (20, 60)), Some(25));
    assert_eq!(first_alert(radar_session(false), 400, (60, 60)), None);
}

// Derivation: ADS-B stops at 20 s and one plot follows. At 23 s it is 3 s on, the limit, so its age
// counts and the track coasts from 27 s, more than 3 s after it. An eighth of a second later it does not:
// the row alone says, by the scans of the radars.
// REQ: OA-REG-098
#[test]
fn the_age_counts_when_ads_b_saw_the_track_up_to_three_intervals_before_its_last_update() {
    let sites = sites();
    for (plot_ms, by_age) in [(23_000, true), (23_125, false)] {
        let seen = at(f64::from(plot_ms) / 1_000.0, 0.0, 0.0);
        let row = plot_row_at(&sites, 0, i64::from(plot_ms) * 1_000_000, seen, None, 400);
        let coasted = coasting(radar_session(false), 45, |t| t <= 20, &[row]);
        assert_eq!(coasted.contains(&27), by_age, "{plot_ms} ms: {coasted:?}");
        assert!(!coasted.contains(&26), "{plot_ms} ms: {coasted:?}");
    }
}

// Derivation: ADS-B reports every 5 s, at 1, 6, 11 s and so on, and the radars see the aircraft at the
// same times. Each report is more than 3 s old in the last second before the next, so the track coasts in
// that one, as without radar, from the first report that finds it confirmed.
// REQ: OA-REG-098
#[test]
fn a_track_reported_every_five_seconds_coasts_before_each_report_with_radar_as_without() {
    let every_five = |t: i64| t % 5 == 1;
    let rows = plots(&sites(), 36, &[(0.0, 0.0, 1.0)], [None, None]);
    let plain = coasting(new_surveillance(), 40, every_five, &[]);
    let fused = coasting(radar_session(false), 40, every_five, &rows);
    assert_eq!(plain.last(), Some(&40));
    assert!(
        plain.iter().chain(&fused).all(|t| t % 5 == 0),
        "{plain:?} {fused:?}"
    );
    assert!((15..=40)
        .step_by(5)
        .all(|t| plain.contains(&t) && fused.contains(&t)));
}

// Derivation: the archived hour's profile expects a report every 10 s, so the age counts from 30 s and not
// from 3, with radar as without. The rows' own answer is left out: no flag is given. The radar turns in
// 12 s, so that the fusion keeps the track for 72 s; with one of 5 s it would end it at 30.
// REQ: OA-REG-098
#[test]
fn with_radar_the_limit_is_three_of_the_profiles_intervals() {
    let archived = SurveillanceProfile {
        tracker_timing: TrackerTimingProfile::ArchivedFixed10_30_120V1,
        ..DEFAULT_SURVEILLANCE_PROFILE
    };
    let session = || {
        surveillance_new_with_profile(test_model(), test_config(100.0), archived).expect("session")
    };
    for mut s in [session(), one_radar(session(), 12_000).1] {
        for second in 1..=60 {
            let t = second * SECOND_NS;
            surveillance_begin(&mut s, t).expect("begin");
            if second <= 20 {
                surveillance_event(&mut s, &calling(second, 0.0, None)).expect("position");
            }
            surveillance_finish(&mut s, None).expect("frame");
            if second >= 20 {
                let coasts = coasting_by_report_age(&s, ADDRESS, t, 0);
                assert_eq!(coasts, second > 50, "{second} s");
            }
        }
    }
}

/// The address of the aircraft of [`shown_under_an_area`] that descends.
const UPPER: u32 = 0x222222;

/// Two aircraft fly east together at 100 m/s, 500 m apart: one level at 9,000 ft and [`UPPER`] behind
/// it, `over_ft` over it, that descends at 300 ft/min. An area over them inhibits conflict alert and
/// ends `edge_m` metres east of where the first is at 1 s. Each is reported in the seconds `reported`
/// gives, the upper one below the quality bar, so uncertain, when `poor` says so. The seconds to 12 in
/// which their alert is shown; they are in conflict at 12 s, so an area is what hides it then.
fn shown_under_an_area(
    mut s: Surveillance,
    (edge_m, over_ft, poor): (f64, i32, bool),
    reported: impl Fn(u32, i64) -> bool,
) -> Vec<i64> {
    let lon_per_m = DEG_LON_PER_S / SPEED_MPS;
    let mut seen = Vec::new();
    for second in 1..=12 {
        let t = second * SECOND_NS;
        surveillance_begin(&mut s, t).expect("begin");
        if second == 1 {
            let east = ((-87.0 + edge_m * lon_per_m) * 1e7) as i32;
            let corners = ((400_000_000, -880_000_000), (420_000_000, east));
            surveillance_measure_inhibit(&mut s, corners, (0, 20_000), t).unwrap();
        }
        let descended = 5 * i32::try_from(second).unwrap();
        for (address, behind_m, height, rate) in [
            (0x111111, 0.0, 9_000, 0),
            (UPPER, 500.0, 9_000 + over_ft - descended, -300),
        ] {
            if !reported(address, second) {
                continue;
            }
            let east_m = 100.0 * (second - 1) as f64 - behind_m;
            let place = (41.0, -87.0 + east_m * lon_per_m);
            let mut event = adsb_event(second, address, place, 100_000);
            if let EventKind::Position {
                altitude_ft,
                vertical_rate_fpm,
                accuracy,
                ..
            } = &mut event.kind
            {
                *altitude_ft = Some(height);
                *vertical_rate_fpm = Some(rate);
                accuracy.low_quality = poor && address == UPPER;
            }
            surveillance_event(&mut s, &event).expect("position");
        }
        let far = adsb_event(second, 0x333333, at(second as f64, 0.8, 0.0), 200_000);
        surveillance_event(&mut s, &far).expect("position");
        let frame = surveillance_finish(&mut s, None).expect("frame");
        if !frame.ca_open.is_empty() {
            seen.push(second);
        }
        assert!(second < 12 || !ca_open(&s.ca).is_empty(), "{second} s");
    }
    seen
}

// Derivation: the upper aircraft is 890 ft over the other. Their reports stop at 2 s, so from 6 s they
// coast and the vertical limit is 500 ft in place of 300. At 12 s the tracker has the descent at 3.3
// ft/s and 847 ft between them, 195 ft less for the age of the heights: the loss is 46 s on, 5.7 km from
// where they were at 1 s, and without the allowance 106 s on, at 11.7 km. The area ends at 9 km, between
// the two: it does not hold the later one, so the pair is shown. An area that holds both hides it.
// REQ: OA-CA-035, OA-REG-098
#[test]
fn an_area_does_not_hide_a_pair_for_the_loss_that_only_its_coasting_brings_inside() {
    for (edge_m, shown) in [(9_000.0, true), (40_000.0, false)] {
        for s in [new_surveillance(), radar_session(false)] {
            let seen = shown_under_an_area(s, (edge_m, 890, false), |_, second| second <= 2);
            assert_eq!(seen.contains(&12), shown, "{edge_m} m: {seen:?}");
        }
    }
}

// Derivation: the upper aircraft is 1,060 ft over the other and reported to the end with a poor position,
// so uncertain: the vertical limit is 400 ft and the loss, from 10 s on, within the 120 s looked ahead.
// The lower one is not reported after 8 s and coasts at 12 s: the limit is 500 ft. There are then 1,000
// ft between them, 35 ft less for the age of a height, closing at 5 ft/s: the loss is 93 s on, 10.4 km
// from where they were at 1 s, and with the uncertain track's 100 ft alone 113 s on, at 12.4 km. Without
// either there is none in 120 s. The area ends at 11.4 km: the pair stays shown when the other coasts.
// REQ: OA-CA-035, OA-REG-098
#[test]
fn an_area_does_not_hide_an_uncertain_pair_because_the_other_track_coasts_too() {
    for (edge_m, expected) in [(11_400.0, vec![10, 11, 12]), (40_000.0, vec![])] {
        for s in [new_surveillance(), radar_session(false)] {
            let reported = |address, second| address == UPPER || second <= 8;
            let seen = shown_under_an_area(s, (edge_m, 1_060, true), reported);
            assert_eq!(seen, expected, "{edge_m} m");
        }
    }
}
