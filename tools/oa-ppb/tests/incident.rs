//! The incident replay on tracks and reports written for these tests; no real row is used.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ca::{AF_ALT_UNKNOWN, AF_COAST, AF_RATE_UNKNOWN, AF_UNCERTAIN};
use oa_ppb::incident::{analyse, ca_config, minute_before, Params, TERMINAL_H_NM, TERMINAL_V_FT};
use oa_ppb::incident_cmd::{parse, render, utc};
use oa_ppb::reader::{read_capture, AdsReport, FlightPoint, Options, NM_M};
use oa_ppb::truth::{Truth, Who, FLIGHT_BASE};
use oa_track::radar::NONE_ALT;
use oa_track::{output_new, output_push, OutRow, TrackOutput, NO_IDENT, NO_IDENT_NS};
use oa_track::{O_COAST, O_HAS_ALT, O_TICK};
use std::collections::BTreeMap;
use std::io::Cursor;

const NS: i64 = 1_000_000_000;
const T0: i64 = 1_700_000_000 * NS;
const LAT0: f64 = 40.0;
const LON0: f64 = -80.0;
const M_PER_DEG: f64 = 111_195.0;
const MINIMA: (f64, f64) = (5556.0, 1000.0);

fn lat_of(y_m: f64) -> f64 {
    LAT0 + y_m / M_PER_DEG
}

fn lon_of(x_m: f64) -> f64 {
    LON0 + x_m / (M_PER_DEG * LAT0.to_radians().cos())
}

/// One flight written as it is flown: east position at second 0, north position, speed east, and
/// altitude.
#[derive(Clone, Copy)]
struct Flight {
    addr: u32,
    x0: f64,
    y_m: f64,
    vx: f64,
    alt_ft: f32,
}

impl Flight {
    fn at(&self, sec: i64) -> (f64, f64) {
        (lat_of(self.y_m), lon_of(self.x0 + self.vx * sec as f64))
    }
}

fn row(f: &Flight, sec: i64, flags: u16) -> OutRow {
    let (lat, lon) = f.at(sec);
    OutRow {
        t_ns: T0 + sec * NS,
        addr: f.addr,
        ident: NO_IDENT,
        ident_ns: NO_IDENT_NS,
        ident_conflict: 0,
        lat_e7: (lat * 1e7).round() as i32,
        lon_e7: (lon * 1e7).round() as i32,
        vel_east_mps: f.vx as f32,
        vel_north_mps: 0.0,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        turn_rate_rps: 0.0,
        alt_ft: f.alt_ft,
        alt_var_ft2: 100.0,
        vrate_fpm: 0.0,
        vrate_var_fps2: 1.0,
        mu_h: [1.0, 0.0],
        mu_v: [1.0, 0.0],
        flags,
    }
}

const TICK: u16 = O_TICK | O_HAS_ALT;

fn table(flights: &[Flight], seconds: std::ops::RangeInclusive<i64>, flags: u16) -> TrackOutput {
    let mut out = output_new(100_000);
    for sec in seconds {
        for f in flights {
            output_push(&mut out, &row(f, sec, flags));
        }
    }
    out
}

fn reports(f: &Flight, icao: u32, seconds: std::ops::RangeInclusive<i64>) -> Vec<AdsReport> {
    seconds
        .map(|sec| {
            let (lat, lon) = f.at(sec);
            AdsReport {
                time_ns: T0 + sec * NS,
                icao,
                lat_deg: lat,
                lon_deg: lon,
                alt_ft: f.alt_ft as i32,
                mode_a: 0,
            }
        })
        .collect()
}

/// Two aircraft flying at each other along one line, 60 km apart, 400 m/s together: they meet at
/// second 150.
fn head_on(y_m: f64, addrs: (u32, u32)) -> [Flight; 2] {
    [
        Flight {
            addr: addrs.0,
            x0: -30_000.0,
            y_m,
            vx: 200.0,
            alt_ft: 10_000.0,
        },
        Flight {
            addr: addrs.1,
            x0: 30_000.0,
            y_m,
            vx: -200.0,
            alt_ft: 10_000.0,
        },
    ]
}

fn params(pair: Option<(u32, u32)>) -> Params {
    Params {
        h_m: MINIMA.0,
        v_ft: MINIMA.1,
        event_ns: T0 + 150 * NS,
        window_ns: 300 * NS,
        pair,
        subject: None,
        event_pos: None,
    }
}

fn truth_of(flights: &[Flight; 2], seconds: std::ops::RangeInclusive<i64>) -> Truth {
    let mut ads = reports(&flights[0], 0xA0_0001, seconds.clone());
    ads.extend(reports(&flights[1], 0xA0_0002, seconds));
    Truth::new(&ads, &BTreeMap::new(), &BTreeMap::new())
}

// REQ: OA-PPB-012
#[test]
fn a_head_on_pair_is_alerted_ahead_of_the_event_and_both_tracks_are_held() {
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let out = table(&flights, 0..=170, TICK);
    let truth = truth_of(&flights, 0..=170);
    let a = analyse(&out, &truth, &params(Some((0xA0_0001, 0xA0_0002)))).unwrap();
    assert_eq!(a.cycles, 171);
    assert_eq!(a.tracks_max, 2);
    assert_eq!((a.work_short, a.input_short, a.log_overflow), (0, 0, 0));
    // Both aircraft are in the reports and held by a track for the 301 seconds of the window
    // that the run covers (0 to 170 of the 300 s either side of 150).
    assert_eq!(a.held.seconds, 171);
    assert_eq!((a.held.a, a.held.b, a.held.both), (171, 171, 171));
    assert_eq!(a.held.at_event, Some((true, true)));
    // A radar-only style track carries no aircraft address.
    assert_eq!((a.held.own_a, a.held.own_b), (0, 0));
    assert_eq!(a.pair_alerts.len(), 1);
    let first = a.alerts[a.pair_alerts[0]];
    // The pair closes at 400 m/s from 60 km; loss is predicted 120 s ahead once the gap is under
    // 5,556 m plus both radii (about 24 m each) plus 120 s of closing: 53,652 m, at second 15.9.
    let start = (first.start_ns - T0) / NS;
    assert!((15..=17).contains(&start), "{start}");
    assert!(first.ttl_first_s > 118.0 && first.ttl_first_s <= 120.0);
    // The alert lasts through the pass and ends once they are apart again, not before the event.
    assert!(first.end_ns >= T0 + 150 * NS);
    assert!(first.min_h_miss_m < 50.0);
    assert_eq!(first.flags & (AF_COAST | AF_UNCERTAIN), 0);
    // Nothing else flies, so no other pair is alerted.
    assert_eq!(a.alerts.len(), 1);
}

// REQ: OA-PPB-012
#[test]
fn another_pair_in_the_same_minutes_is_counted_apart_from_the_event_pair() {
    let event = head_on(0.0, (0x10_0001, 0x10_0002));
    // A second head-on pair 100 km north, meeting at second 150 too; one far south that never
    // closes (both go east, 20 km apart).
    let other = head_on(100_000.0, (0x10_0003, 0x10_0004));
    let apart = [
        Flight {
            addr: 0x10_0005,
            x0: -30_000.0,
            y_m: -100_000.0,
            vx: 200.0,
            alt_ft: 10_000.0,
        },
        Flight {
            addr: 0x10_0006,
            x0: -10_000.0,
            y_m: -100_000.0,
            vx: 200.0,
            alt_ft: 10_000.0,
        },
    ];
    let mut all = event.to_vec();
    all.extend(other);
    all.extend(apart);
    let out = table(&all, 0..=170, TICK);
    let truth = truth_of(&event, 0..=170);
    let a = analyse(&out, &truth, &params(Some((0xA0_0001, 0xA0_0002)))).unwrap();
    assert_eq!(a.pair_alerts.len(), 1);
    assert_eq!(a.alerts.len(), 2);
    let others: Vec<_> = a
        .alerts
        .iter()
        .enumerate()
        .filter(|(i, _)| !a.pair_alerts.contains(i))
        .collect();
    assert_eq!(others.len(), 1);
    assert_eq!(
        (others[0].1.addr_a, others[0].1.addr_b),
        (0x10_0003, 0x10_0004)
    );
    let text = render(&a, &params(Some((0xA0_0001, 0xA0_0002))), "synthetic");
    assert!(text.contains("alerts on other pairs within 5 min of the event: 1 episodes on 1 pairs"));
    assert!(text.contains("alert on the pair: 1 episode(s) in the replay"));
    assert!(text.contains("tracks holding the pair"));
}

// REQ: OA-PPB-012
#[test]
fn an_alert_held_for_its_120_s_is_not_counted_open_with_the_ones_the_scope_shows() {
    // One pair meets at second 150 and its alert leaves the scope some 15 s later but is held until
    // some 135 s after that; another pair 100 km north meets at second 330 and is alerted from about
    // second 210. They are never shown together: at most one alert is open.
    let first = head_on(0.0, (0x10_0001, 0x10_0002));
    let mut second = head_on(100_000.0, (0x10_0003, 0x10_0004));
    second[0].x0 = -66_000.0;
    second[1].x0 = 66_000.0;
    let mut all = first.to_vec();
    all.extend(second);
    let out = table(&all, 0..=360, TICK);
    let truth = truth_of(&first, 0..=360);
    let a = analyse(&out, &truth, &params(Some((0xA0_0001, 0xA0_0002)))).unwrap();
    assert_eq!(a.alerts.len(), 2);
    assert_eq!(a.open_max_in_window, 1);
}

// REQ: OA-PPB-012
#[test]
fn a_pair_that_leaves_the_scope_and_returns_inside_the_hold_is_a_new_episode_from_its_return() {
    // A head-on pair, in conflict from its first alert. From second 100 to 124 the second aircraft
    // is 5,000 ft higher (a known altitude with no climb), so the pair is out of conflict: the alert
    // stays on the scope for 3 s and is held for the rest. At 125 s the altitudes are the same
    // again and it is the same alert in conflict.
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let mut out = output_new(100_000);
    for sec in 0..=170 {
        let mut second = flights[1];
        if (100..=124).contains(&sec) {
            second.alt_ft += 5_000.0;
        }
        output_push(&mut out, &row(&flights[0], sec, TICK));
        output_push(&mut out, &row(&second, sec, TICK));
    }
    let truth = truth_of(&flights, 0..=170);
    let a = analyse(&out, &truth, &params(Some((0xA0_0001, 0xA0_0002)))).unwrap();
    assert_eq!(a.alerts.len(), 2);
    // The first episode ends with its conflict, at 99 s, and the second begins at the return.
    assert_eq!(a.alerts[0].end_ns, T0 + 99 * NS);
    assert_eq!(a.alerts[1].start_ns, T0 + 125 * NS);
    assert_eq!(a.alerts[1].addr_a, a.alerts[0].addr_a);
    assert_eq!(a.alerts[1].addr_b, a.alerts[0].addr_b);
}

// REQ: OA-PPB-012
#[test]
fn a_pair_whose_second_aircraft_has_no_track_is_not_held_and_not_alerted() {
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let out = table(&flights[..1], 0..=170, TICK);
    let truth = truth_of(&flights, 0..=170);
    let a = analyse(&out, &truth, &params(Some((0xA0_0001, 0xA0_0002)))).unwrap();
    assert_eq!((a.held.a, a.held.b, a.held.both), (171, 0, 0));
    assert_eq!(a.held.at_event, Some((true, false)));
    assert!(a.pair_alerts.is_empty());
    assert!(a.alerts.is_empty());
    let text = render(&a, &params(Some((0xA0_0001, 0xA0_0002))), "synthetic");
    assert!(text.contains("alert on the pair: none"));
}

// REQ: OA-PPB-012
#[test]
fn one_track_nearest_to_both_aircraft_holds_only_one_of_them() {
    // Two aircraft 200 m apart, one track between them: the track holds one aircraft, not both.
    let mut flights = head_on(0.0, (0x10_0001, 0x10_0002));
    flights[0].x0 = 0.0;
    flights[0].vx = 0.0;
    flights[1].x0 = 200.0;
    flights[1].vx = 0.0;
    let mid = Flight {
        addr: 0x10_0009,
        x0: 100.0,
        vx: 0.0,
        ..flights[0]
    };
    let out = table(&[mid], 0..=10, TICK);
    let truth = truth_of(&flights, 0..=10);
    let mut p = params(Some((0xA0_0001, 0xA0_0002)));
    p.event_ns = T0 + 5 * NS;
    let a = analyse(&out, &truth, &p).unwrap();
    assert_eq!((a.held.a, a.held.b, a.held.both), (11, 0, 0));
    // The same two with a second track beside the first: both are held.
    let out = table(&[mid, flights[1]], 0..=10, TICK);
    let a = analyse(&out, &truth, &p).unwrap();
    assert_eq!(a.held.both, 11);
}

// REQ: OA-PPB-012
#[test]
fn a_track_over_a_nautical_mile_or_a_thousand_feet_away_does_not_hold_the_aircraft() {
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let truth = truth_of(&flights, 0..=10);
    let mut p = params(Some((0xA0_0001, 0xA0_0002)));
    p.event_ns = T0 + 5 * NS;
    let moved = |dx: f64, alt: f32| {
        let mut t = flights;
        t[0].x0 += dx;
        t[0].alt_ft = alt;
        t[1].x0 -= dx;
        t[1].alt_ft = alt;
        analyse(&table(&t, 0..=10, TICK), &truth, &p).unwrap().held
    };
    assert_eq!(moved(0.0, 10_000.0).both, 11);
    // 1,800 m is inside a nautical mile (1,852 m); 1,900 m is not. The track moves one way and
    // the aircraft the other way would be 2 x dx apart, so each is displaced by dx alone here.
    assert_eq!(moved(1_800.0, 10_000.0).a, 11);
    assert_eq!(moved(1_900.0, 10_000.0).a, 0);
    // 1,000 ft is held, 1,001 ft is not.
    assert_eq!(moved(0.0, 10_999.0).a, 11);
    assert_eq!(moved(0.0, 11_001.0).a, 0);
}

// REQ: OA-PPB-012
#[test]
fn only_rows_stamped_at_the_cutoff_reach_conflict_alert() {
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let mut out = table(&flights, 0..=170, TICK);
    // An update row half a second after each cutoff, far from the aircraft, and a row at a
    // cutoff that is not a tick: neither is a track at the cutoff.
    for sec in 0..=170 {
        let mut r = row(&flights[0], sec, O_HAS_ALT);
        r.t_ns += NS / 2;
        r.lat_e7 += 5_000_000;
        r.addr = 0x10_0007;
        output_push(&mut out, &r);
        let mut r = row(&flights[0], sec, O_HAS_ALT);
        r.addr = 0x10_0008;
        output_push(&mut out, &r);
    }
    let truth = truth_of(&flights, 0..=170);
    let a = analyse(&out, &truth, &params(Some((0xA0_0001, 0xA0_0002)))).unwrap();
    assert_eq!(a.tracks_max, 2);
    assert_eq!(a.alerts.len(), 1);
    assert_eq!(a.stats.tracks, 2 * 171);
}

// REQ: OA-PPB-012
#[test]
fn a_coasting_track_widens_the_alert_and_the_report_says_so() {
    let mut flights = head_on(0.0, (0x10_0001, 0x10_0002));
    // Separated by 8 km abreast: outside the minima, so only a poor track can raise an alert.
    flights[0].vx = 0.0;
    flights[0].x0 = 0.0;
    flights[1].vx = 0.0;
    flights[1].x0 = 8_000.0;
    let truth = truth_of(&flights, 0..=60);
    let mut p = params(Some((0xA0_0001, 0xA0_0002)));
    p.event_ns = T0 + 30 * NS;
    let plain = analyse(&table(&flights, 0..=60, TICK), &truth, &p).unwrap();
    assert!(plain.alerts.is_empty());
    let mut out = output_new(10_000);
    for sec in 0..=60 {
        output_push(&mut out, &row(&flights[0], sec, TICK | O_COAST));
        let mut r = row(&flights[1], sec, TICK | O_COAST);
        r.pos_cov_m2 = [4.0e6, 0.0, 4.0e6];
        output_push(&mut out, &r);
    }
    let a = analyse(&out, &truth, &p).unwrap();
    assert_eq!(a.pair_alerts.len(), 1);
    let rec = a.alerts[a.pair_alerts[0]];
    assert_ne!(rec.flags & AF_COAST, 0);
    let text = render(&a, &p, "synthetic");
    assert!(text.contains("first alert with no coasting or uncertain track in it: none"));
    assert!(text.contains("widened by a coasting or uncertain track: true"));
}

// REQ: OA-PPB-012
#[test]
fn one_aircraft_alone_is_watched_and_its_alerts_are_its_own() {
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let out = table(&flights, 0..=170, TICK);
    let truth = truth_of(&flights, 0..=170);
    let mut p = params(None);
    p.subject = Some(0xA0_0001);
    let a = analyse(&out, &truth, &p).unwrap();
    assert_eq!(a.held.seconds, 171);
    assert_eq!((a.held.a, a.held.b), (171, 0));
    assert_eq!(a.subject_alerts.len(), 1);
    assert!(a.pair_alerts.is_empty());
    let text = render(&a, &p, "synthetic");
    assert!(text.contains("alert on the aircraft: 1 episode(s)"));
    assert!(text.contains("alerts on other pairs within 5 min of the event: 0 episodes"));
}

// REQ: OA-PPB-012
#[test]
fn a_track_carrying_the_aircrafts_own_address_is_counted_apart() {
    let flights = head_on(0.0, (0xA0_0001, 0xA0_0002));
    let out = table(&flights, 0..=20, TICK);
    let truth = truth_of(&flights, 0..=20);
    let mut p = params(Some((0xA0_0001, 0xA0_0002)));
    p.event_ns = T0 + 10 * NS;
    let a = analyse(&out, &truth, &p).unwrap();
    assert_eq!((a.held.own_a, a.held.own_b), (21, 21));
}

// REQ: OA-PPB-012
#[test]
fn the_configuration_is_the_sessions_with_the_terminal_minima() {
    let session = oa_regional_session::surveillance::regional_ca_config(
        oa_regional_session::runtime::RegionalRunProfile::scale_tracks().surveillance,
        None,
    );
    let mine = ca_config(TERMINAL_H_NM * NM_M, TERMINAL_V_FT);
    assert_eq!(mine.default_volume.h_m, 5556.0);
    assert_eq!(mine.default_volume.v_ft, 1000.0);
    let mut expect = session;
    expect.default_volume.h_m = 5556.0;
    expect.default_volume.v_ft = 1000.0;
    assert_eq!(mine, expect);
    assert_eq!(mine.look_ahead_ns, 120 * NS);
    // The hold of OA-CA-076: 120 s, of which the scope shows an alert 3 s after its conflict.
    assert_eq!(mine.hysteresis_ns, 120 * NS);
    assert_eq!(
        oa_regional_session::surveillance::CA_DISPLAY_HOLD_NS,
        3 * NS
    );
    // The session's own development volume is not the terminal minima.
    assert_ne!(session.default_volume.h_m, 5556.0);
}

fn ads_at(icao: u32, sec: i64, lat: f64, lon: f64, alt: i32) -> AdsReport {
    AdsReport {
        time_ns: T0 + sec * NS,
        icao,
        lat_deg: lat,
        lon_deg: lon,
        alt_ft: alt,
        mode_a: 0,
    }
}

// REQ: OA-PPB-012
#[test]
fn a_position_is_between_two_reports_not_further_apart_than_twelve_seconds() {
    let list = [
        ads_at(1, 0, 40.0, -80.0, 1000),
        ads_at(1, 10, 40.1, -80.2, 2000),
        ads_at(1, 22, 40.2, -80.4, NONE_ALT),
        ads_at(1, 40, 41.0, -81.0, 3000),
    ];
    let t = Truth::new(&list, &BTreeMap::new(), &BTreeMap::new());
    let p = t.at(1, T0 + 5 * NS).unwrap();
    assert!((p.lat_deg - 40.05).abs() < 1e-12 && (p.lon_deg + 80.1).abs() < 1e-12);
    assert!((p.alt_ft.unwrap() - 1500.0).abs() < 1e-9);
    // Twelve seconds apart is joined, with an unknown altitude taking the known one.
    let p = t.at(1, T0 + 16 * NS).unwrap();
    assert!((p.lat_deg - 40.15).abs() < 1e-12);
    assert_eq!(p.alt_ft, Some(2000.0));
    // Eighteen seconds apart is not joined: three seconds from a report takes it, four does not.
    assert_eq!(t.at(1, T0 + 25 * NS).unwrap().lat_deg, 40.2);
    assert!(t.at(1, T0 + 26 * NS).is_none());
    assert_eq!(t.at(1, T0 + 37 * NS).unwrap().lat_deg, 41.0);
    assert!(t.at(1, T0 + 36 * NS).is_none());
    // Before the first and after the last report: the nearest within three seconds, else none.
    assert_eq!(t.at(1, T0 - 3 * NS).unwrap().lat_deg, 40.0);
    assert!(t.at(1, T0 - 3 * NS - 1).is_none());
    assert_eq!(t.at(1, T0 + 43 * NS).unwrap().lat_deg, 41.0);
    assert!(t.at(1, T0 + 43 * NS + 1).is_none());
    assert!(t.at(2, T0).is_none());
    // Exactly twelve seconds apart is joined; thirteen is not.
    let list = [ads_at(3, 0, 40.0, -80.0, 0), ads_at(3, 12, 40.12, -80.0, 0)];
    let t = Truth::new(&list, &BTreeMap::new(), &BTreeMap::new());
    assert!((t.at(3, T0 + 6 * NS).unwrap().lat_deg - 40.06).abs() < 1e-12);
    let list = [ads_at(3, 0, 40.0, -80.0, 0), ads_at(3, 13, 40.13, -80.0, 0)];
    let t = Truth::new(&list, &BTreeMap::new(), &BTreeMap::new());
    assert!(t.at(3, T0 + 6 * NS).is_none());
}

// REQ: OA-PPB-012
#[test]
fn the_closest_approach_is_by_the_larger_of_the_two_ratios_and_moving_aircraft_only() {
    let mut list = Vec::new();
    // Aircraft 1 flies east at 1 km a second at 5,000 ft. Aircraft 2 flies west along the line
    // 3 km north of it at 5,400 ft and passes it at second 20. Aircraft 3 sits 300 m from where
    // aircraft 1 passes, on the ground, at 5,000 ft: closer, but not moving.
    for s in 0..=40 {
        let x = f64::from(i32::try_from(s).unwrap()) * 1000.0;
        list.push(ads_at(1, s, lat_of(0.0), lon_of(x), 5000));
        list.push(ads_at(
            2,
            s,
            lat_of(3000.0),
            lon_of(20_000.0 + 20_000.0 - x),
            5400,
        ));
        list.push(ads_at(3, s, lat_of(300.0), lon_of(20_000.0), 5000));
    }
    let t = Truth::new(&list, &BTreeMap::new(), &BTreeMap::new());
    let ap = t.closest_approach(1, 2, MINIMA, true).unwrap();
    assert_eq!(ap.t_ns, T0 + 20 * NS);
    assert!((ap.h_m - 3000.0).abs() < 5.0);
    assert_eq!(ap.v_ft, Some(400.0));
    // The score is the larger of horizontal over 5,556 m and vertical over 1,000 ft: 0.54 by
    // distance and 0.4 by height.
    assert!((ap.score - 3000.0 / 5556.0).abs() < 2e-3);
    let (partner, near) = t.nearest_partner(1, MINIMA).unwrap();
    assert_eq!(partner, 2);
    assert_eq!(near.t_ns, ap.t_ns);
    // Without the moving test the parked aircraft is the closest.
    let parked = t.closest_approach(1, 3, MINIMA, false).unwrap();
    assert!(parked.h_m < 5.0 + 300.0);
    assert!(parked.score < ap.score);
    // The whole-file search finds the one moving pair as well.
    let (a, b, found) = t.closest_pair(MINIMA).unwrap();
    assert_eq!((a, b), (1, 2));
    assert_eq!(found.t_ns, ap.t_ns);
    // With the altitudes unknown the score is by distance alone.
    let mut list = Vec::new();
    for s in 0..=40 {
        let x = f64::from(i32::try_from(s).unwrap()) * 1000.0;
        list.push(ads_at(1, s, lat_of(0.0), lon_of(x), NONE_ALT));
        list.push(ads_at(2, s, lat_of(3000.0), lon_of(40_000.0 - x), 9000));
    }
    let t = Truth::new(&list, &BTreeMap::new(), &BTreeMap::new());
    let ap = t.closest_approach(1, 2, MINIMA, true).unwrap();
    assert_eq!(ap.v_ft, None);
    assert!((ap.score - 3000.0 / 5556.0).abs() < 2e-3);
    // Aircraft that never share a time have no approach.
    let list = [ads_at(1, 0, 40.0, -80.0, 0), ads_at(2, 100, 40.0, -80.0, 0)];
    let t = Truth::new(&list, &BTreeMap::new(), &BTreeMap::new());
    assert!(t.closest_approach(1, 2, MINIMA, false).is_none());
    assert!(t.closest_pair(MINIMA).is_none());
}

// REQ: OA-PPB-012
#[test]
fn a_name_is_a_callsign_or_six_hex_digits_and_a_flight_without_an_address_is_numbered_apart() {
    assert_eq!(Who::parse("0xABCDEF"), Some(Who::Icao(0xAB_CDEF)));
    assert_eq!(Who::parse("abcdef"), Some(Who::Icao(0xAB_CDEF)));
    assert_eq!(Who::parse("0x123456"), Some(Who::Icao(0x12_3456)));
    assert_eq!(
        Who::parse("123456"),
        Some(Who::Callsign("123456".to_owned()))
    );
    assert_eq!(Who::parse("helo1"), Some(Who::Callsign("HELO1".to_owned())));
    assert_eq!(Who::parse("CALL1"), Some(Who::Callsign("CALL1".to_owned())));
    assert_eq!(Who::parse("  "), None);
    assert_eq!(
        Who::parse("0xZZZZZZ"),
        Some(Who::Callsign("0XZZZZZZ".to_owned()))
    );
    let ads = [ads_at(0xA_BC1, 0, 40.0, -80.0, 100)];
    let calls = BTreeMap::from([(0xA_BC1, "CALL1 ".to_owned()), (0x999, "GONE".to_owned())]);
    let point = |s: i64| FlightPoint {
        time_ns: T0 + s * NS,
        lat_deg: 40.5,
        lon_deg: -80.5,
        alt_ft: NONE_ALT,
    };
    let flights = BTreeMap::from([
        ("HELO1".to_owned(), vec![point(0), point(1)]),
        // Carried by an ADS-B aircraft already: not a second aircraft.
        ("CALL1".to_owned(), vec![point(0)]),
    ]);
    let t = Truth::new(&ads, &calls, &flights);
    assert_eq!(t.aircraft().count(), 2);
    assert_eq!(t.resolve(&Who::Callsign("call1".to_owned())), Ok(0xA_BC1));
    assert_eq!(
        t.resolve(&Who::Callsign("HELO1".to_owned())),
        Ok(FLIGHT_BASE)
    );
    assert_eq!(t.label(FLIGHT_BASE), "flight HELO1");
    assert_eq!(t.label(0xA_BC1), "0x00ABC1");
    assert_eq!(t.resolve(&Who::Icao(0xA_BC1)), Ok(0xA_BC1));
    assert!(t.resolve(&Who::Icao(0x1)).unwrap_err().contains("0x000001"));
    assert!(t.resolve(&Who::Callsign("NOPE".to_owned())).is_err());
    // A callsign with no ADS-B report is not an aircraft of the truth.
    assert!(t.resolve(&Who::Callsign("GONE".to_owned())).is_err());
    assert_eq!(t.find("hel"), vec![(FLIGHT_BASE, "HELO1".to_owned())]);
    assert_eq!(t.find("all").len(), 1);
    assert_eq!(t.reports(FLIGHT_BASE).len(), 2);
    assert_eq!(t.reports(FLIGHT_BASE)[0].alt_ft, NONE_ALT);
    // Two aircraft with one callsign must be named by address.
    let ads = [ads_at(1, 0, 40.0, -80.0, 0), ads_at(2, 0, 40.0, -80.0, 0)];
    let calls = BTreeMap::from([(1, "DUP1".to_owned()), (2, "DUP1".to_owned())]);
    let t = Truth::new(&ads, &calls, &BTreeMap::new());
    assert!(t
        .resolve(&Who::Callsign("DUP1".to_owned()))
        .unwrap_err()
        .contains("2 aircraft"));
}

fn args(list: &[&str]) -> Result<oa_ppb::incident_cmd::Args, String> {
    parse(&list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
}

// REQ: OA-PPB-012
#[test]
fn the_command_line_is_read_with_its_limits() {
    let a = args(&[
        "--ads",
        "ADS,ADB",
        "--aircraft",
        "helo1",
        "--with",
        "0xB12345",
    ])
    .unwrap();
    assert_eq!(a.read.ads_sensors, vec!["ADS", "ADB"]);
    assert_eq!(a.aircraft, Some(Who::Callsign("HELO1".to_owned())));
    assert_eq!(a.with, Some(Who::Icao(0xB1_2345)));
    assert_eq!((a.h_nm, a.v_ft), (3.0, 1000.0));
    assert_eq!((a.pre_min, a.post_min, a.window_min), (12, 5, 5));
    let a = args(&[
        "--event",
        "Jan 02 2024 03:04:05.000",
        "--h-nm",
        "0.1",
        "--v-ft",
        "50",
        "--pre-min",
        "240",
        "--post-min",
        "240",
        "--window-min",
        "240",
    ])
    .unwrap();
    assert_eq!(a.event_ns, Some(1_704_164_645_000_000_000));
    assert_eq!((a.h_nm, a.v_ft, a.window_min), (0.1, 50.0, 240));
    for bad in [
        &["--h-nm", "0.09"][..],
        &["--h-nm", "20.1"],
        &["--h-nm"],
        &["--v-ft", "49"],
        &["--v-ft", "10001"],
        &["--pre-min", "0"],
        &["--pre-min", "241"],
        &["--post-min", "x"],
        &["--window-min", "6"],
        &["--post-min", "4"],
        &["--with", "A1"],
        &["--alone"],
        &["--aircraft", "A1", "--alone", "--with", "B2"],
        &["--aircraft", "A1", "--search"],
        &["--aircraft", " "],
        &["--event", "yesterday"],
        &["--ads"],
        &["--nonsense"],
    ] {
        assert!(args(bad).is_err(), "{bad:?}");
    }
    assert!(args(&["--aircraft", "A1", "--alone"]).unwrap().alone);
    assert!(args(&["--search"]).unwrap().search);
    assert_eq!(args(&["--find", "x"]).unwrap().find.as_deref(), Some("x"));
}

// REQ: OA-PPB-012
#[test]
fn a_time_is_written_in_utc_to_the_second() {
    assert_eq!(utc(0), "Jan 01 1970 00:00:00");
    assert_eq!(utc(1_704_164_645 * NS), "Jan 02 2024 03:04:05");
    assert_eq!(
        utc(1_709_164_799 * NS + 999_999_999),
        "Feb 28 2024 23:59:59"
    );
    assert_eq!(utc(1_709_164_800 * NS), "Feb 29 2024 00:00:00");
    assert_eq!(utc(1_709_251_200 * NS), "Mar 01 2024 00:00:00");
    assert_eq!(utc(-NS), "Dec 31 1969 23:59:59");
    assert_eq!(utc(1_735_689_599 * NS), "Dec 31 2024 23:59:59");
}

fn line(vals: &[(usize, &str)]) -> String {
    let mut f = vec![" ".to_owned(); 80];
    for (i, v) in vals {
        f[*i] = (*v).to_owned();
    }
    f.join("\t")
}

// REQ: OA-PPB-012
#[test]
fn the_reader_joins_a_flight_identification_to_an_address_or_keeps_its_positions() {
    let header = "Start Date and Time (UTC) of Plot/Playback File:   Jan 02 2024 00:00:00.\r\n\r\nSite Adapted Sensors and coordinates wrt reference point:\r\n                                     AAA:          X: 0.00 nm - Y: 0.00 nm\r\n                                     ADS:          X: 0.00 nm - Y: 0.00 nm\r\n\r\nSelected Reference Point:                          354844N - 0840035W\r\n\r\nStart Of Data\r\n\r\n";
    let track = |t: &str, id: &str, icao: &str, lat: &str, mode_c: &str| {
        line(&[
            (0, t),
            (1, "AAA"),
            (3, id),
            (6, mode_c),
            (15, "77"),
            (16, "Established"),
            (40, lat),
            (41, "0840035W"),
            (48, icao),
        ])
    };
    let body = [
        track(
            "Jan 02 2024 00:00:01.000",
            "HELO1",
            " ",
            "354844N",
            "  20-V",
        ),
        // Half a second later: thinned, one point a second.
        track(
            "Jan 02 2024 00:00:01.500",
            "HELO1",
            " ",
            "354845N",
            "  20-V",
        ),
        track(
            "Jan 02 2024 00:00:02.000",
            "HELO1  ",
            " ",
            "354846N",
            "  21-I",
        ),
        track(
            "Jan 02 2024 00:00:03.000",
            "JET1",
            "0xb12345",
            "354847N",
            "  30-V",
        ),
        // No position: not kept.
        track("Jan 02 2024 00:00:04.000", "HELO1", " ", " ", "  20-V"),
        // No flight identification: nothing to join.
        track(
            "Jan 02 2024 00:00:05.000",
            " ",
            "0xa00001",
            "354848N",
            "  20-V",
        ),
    ];
    let mut text = header.to_owned();
    for l in &body {
        text.push_str(l);
        text.push_str("\r\n");
    }
    let cap = read_capture(&mut Cursor::new(text.into_bytes()), &Options::default()).unwrap();
    assert_eq!(cap.callsigns.len(), 1);
    assert_eq!(
        cap.callsigns.get(&0xb1_2345).map(String::as_str),
        Some("JET1")
    );
    let pts = &cap.flights["HELO1"];
    assert_eq!(pts.len(), 2);
    assert_eq!(pts[0].alt_ft, 2000);
    assert_eq!(pts[1].time_ns - pts[0].time_ns, NS);
    assert_eq!(pts[1].alt_ft, NONE_ALT);
    assert!((pts[0].lat_deg - (35.0 + 48.0 / 60.0 + 44.0 / 3600.0)).abs() < 1e-9);
    assert_eq!(cap.flights.len(), 1);
}

// REQ: OA-PPB-012
#[test]
fn the_start_of_an_episode_gives_the_separation_and_how_the_vertical_test_went() {
    let flights = head_on(0.0, (0x10_0001, 0x10_0002));
    let truth = truth_of(&flights, 0..=170);
    let p = params(Some((0xA0_0001, 0xA0_0002)));
    // Altitudes and rates known: the vertical test is used.
    let a = analyse(&table(&flights, 0..=170, TICK), &truth, &p).unwrap();
    let rec = a.alerts[a.pair_alerts[0]];
    let start = (rec.start_ns - T0) / NS;
    // Closing at 400 m/s from 60 km: the gap at the first cycle.
    assert!((rec.start_h_m - (60_000.0 - 400.0 * start as f32)).abs() < 30.0);
    assert_eq!(rec.start_v_ft, 0.0);
    assert_eq!(rec.start_alt_ft, [10_000.0, 10_000.0]);
    assert_eq!(rec.start_flags & (AF_ALT_UNKNOWN | AF_RATE_UNKNOWN), 0);
    let text = render(&a, &p, "synthetic");
    assert!(text.contains("vertical 0 ft (altitudes 10000 and 10000 ft), vertical test used"));
    // A vertical rate known on neither track (a large variance): horizontal only, said so.
    let mut out = output_new(100_000);
    for sec in 0..=170 {
        for f in &flights {
            let mut r = row(f, sec, TICK);
            r.vrate_var_fps2 = 10_000.0;
            output_push(&mut out, &r);
        }
    }
    let a = analyse(&out, &truth, &p).unwrap();
    let rec = a.alerts[a.pair_alerts[0]];
    assert_ne!(rec.start_flags & AF_RATE_UNKNOWN, 0);
    assert_eq!(rec.start_v_ft, 0.0);
    let text = render(&a, &p, "synthetic");
    assert!(text.contains("vertical test skipped, a vertical rate unknown (horizontal only)"));
    // No altitude on either track: skipped for that, and the separation unknown.
    let mut out = output_new(100_000);
    for sec in 0..=170 {
        for f in &flights {
            let mut r = row(f, sec, O_TICK);
            r.alt_ft = f32::NAN;
            output_push(&mut out, &r);
        }
    }
    let a = analyse(&out, &truth, &p).unwrap();
    let rec = a.alerts[a.pair_alerts[0]];
    assert_ne!(rec.start_flags & AF_ALT_UNKNOWN, 0);
    assert!(rec.start_v_ft.is_nan());
    let text = render(&a, &p, "synthetic");
    assert!(text.contains("vertical unknown ft"));
    assert!(text.contains("vertical test skipped, an altitude unknown"));
}

// REQ: OA-PPB-012
#[test]
fn the_minute_before_the_event_is_counted_from_it() {
    let e = T0 + 1000 * NS;
    assert_eq!(minute_before(e, e), Some(0));
    assert_eq!(minute_before(e, e - 59 * NS - 999_999_999), Some(0));
    assert_eq!(minute_before(e, e - 60 * NS), Some(1));
    assert_eq!(minute_before(e, e - 599 * NS - 999_999_999), Some(9));
    assert_eq!(minute_before(e, e - 600 * NS), None);
    assert_eq!(minute_before(e, e + 1), None);
}

// REQ: OA-PPB-012
#[test]
fn traffic_within_ten_miles_of_the_event_is_counted_per_minute_and_the_rest_is_not() {
    let event = head_on(0.0, (0x10_0001, 0x10_0002));
    // A head-on pair 12 km (6.5 NM) north and one 100 km north, both meeting at second 150, and
    // a third pair 12 km south whose tracks are coasting.
    let near = head_on(12_000.0, (0x10_0003, 0x10_0004));
    let far = head_on(100_000.0, (0x10_0005, 0x10_0006));
    let mut out = table(&event, 0..=170, TICK);
    for f in near.iter().chain(&far) {
        for sec in 0..=170 {
            output_push(&mut out, &row(f, sec, TICK));
        }
    }
    let poor = head_on(-12_000.0, (0x10_0007, 0x10_0008));
    for f in &poor {
        for sec in 0..=170 {
            let mut r = row(f, sec, TICK | O_COAST);
            r.pos_cov_m2 = [400.0, 0.0, 400.0];
            output_push(&mut out, &r);
        }
    }
    let truth = truth_of(&event, 0..=170);
    let mut p = params(Some((0xA0_0001, 0xA0_0002)));
    p.event_pos = Some((lat_of(0.0), lon_of(0.0)));
    let a = analyse(&out, &truth, &p).unwrap();
    // Cycles exist for the three minutes before second 150 that reach back to second 0.
    assert_eq!(a.cycles_before[0], 60);
    assert_eq!(a.cycles_before[1], 60);
    assert_eq!(a.cycles_before[2], 31);
    assert_eq!(a.cycles_before[3..], [0; 7]);
    let text = render(&a, &p, "synthetic");
    let line = |label: &str| {
        text.lines()
            .find(|l| l.contains(label))
            .unwrap_or_else(|| panic!("{text}"))
            .to_owned()
    };
    // The 100 km pair is not near; the two 12 km pairs are, each as one pair of tracks (the
    // coasting one only in the first line).
    let all = line("(all;");
    let firm = line("(no coasting or uncertain track;");
    assert!(all.ends_with("- - - - - - - 2/2 2/2 2/2"), "{all}");
    assert!(firm.ends_with("- - - - - - - 1/1 1/1 1/1"), "{firm}");
    // Without a position of the event the figure is left out.
    p.event_pos = None;
    let text = render(&analyse(&out, &truth, &p).unwrap(), &p, "synthetic");
    assert!(!text.contains("within 10 NM"));
}

/// A head-on pair 10,000 ft apart in level, the tracker's rate standard deviation of both set to
/// `var` (ft/s squared) with a rate of zero, as the replay reads them.
fn stacked_pair_table(var: f32) -> (TrackOutput, Truth, Params) {
    let mut flights = head_on(0.0, (0x10_0001, 0x10_0002));
    flights[1].alt_ft = 20_000.0;
    let truth = truth_of(&flights, 0..=300);
    let mut out = output_new(100_000);
    for sec in 0..=300 {
        for f in &flights {
            let mut r = row(f, sec, TICK);
            r.vrate_var_fps2 = var;
            output_push(&mut out, &r);
        }
    }
    (out, truth, params(Some((0xA0_0001, 0xA0_0002))))
}

// REQ: OA-CA-087
#[test]
fn a_rate_of_6_ft_per_s_deviation_is_given_a_range_and_the_pair_10000_ft_apart_is_not_alerted() {
    // 5.5 ft/s: not known by the 5 ft/s rule, so the rate is a range of six deviations, which the
    // pair 10,000 ft apart and level cannot close inside the look-ahead; a deviation above the bound
    // of the range (21 ft/s) leaves the rate unknown and the flat bound alerts it, as before.
    let (out, truth, p) = stacked_pair_table(30.0);
    let a = analyse(&out, &truth, &p).unwrap();
    assert!(a.pair_alerts.is_empty(), "{:?}", a.alerts.len());
    let (out, truth, p) = stacked_pair_table(441.0);
    let a = analyse(&out, &truth, &p).unwrap();
    assert!(!a.pair_alerts.is_empty());
}
