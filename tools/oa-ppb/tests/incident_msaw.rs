//! The terrain warning of the incident replay on tracks, a terrain tile and an obstacle written
//! for these tests; no real row, tile or chart is used.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ppb::incident::{analyse, analyse_with, Analysis, Params};
use oa_ppb::incident_cmd::{parse, render};
use oa_ppb::incident_msaw::{msaw_track_of, AltClock, MsawRec, MsawSummary, OwnRates};
use oa_ppb::reader::AdsReport;
use oa_ppb::truth::Truth;
use oa_track::{output_new, output_push, OutRow, TrackOutput, NO_IDENT, NO_IDENT_NS};
use oa_track::{O_COAST, O_HAS_ALT, O_IDENTITY_UNCONFIRMED, O_TICK, O_UNCERTAIN};
use std::collections::BTreeMap;
use std::path::PathBuf;

const NS: i64 = 1_000_000_000;
const T0: i64 = 1_700_000_000 * NS;
/// The obstacle of the test file, and so the centre of the covered cell and of the terrain patch.
const LAT: f64 = 30.0 + 10.0 / 60.0 + 45.0 / 3600.0;
const LON: f64 = -(88.0 + 4.0 / 60.0 + 39.0 / 3600.0);
const TICK: u16 = O_TICK | O_HAS_ALT;

const DOF_TEXT: &str = "  CURRENCY DATE = 09/27/26\r\n\
LATITUDE     LONGITUDE     OBSTACLE             AGL   AMSL LT ACC MAR FAA          ACTION\r\n\
OAS#      V CO ST CITY             DEG MIN SEC  DEG MIN SEC   TYPE                 HT    HT     H V IND STUDY           JDATE\r\n\
-------------------------------------------------------------------------------------------------------------------------------\r\n\
01-001307 O US AL DAUPHIN ISLAND   30 10 45.00N 088 04 39.00W RIG                1 00236 00236 R 5 D M 1990ASO01578OE C 2014138 \r\n";

/// A GeoTIFF of 32-bit floats, one strip, little endian, sample (0, 0) centred on (`lat0`, `lon0`).
fn geotiff(w: u32, h: u32, value: f32, lat0: f64, lon0: f64, step: f64) -> Vec<u8> {
    let mut out = vec![b'I', b'I', 42, 0, 0, 0, 0, 0];
    let strip_at = out.len() as u32;
    for _ in 0..w * h {
        out.extend_from_slice(&value.to_le_bytes());
    }
    let strip_len = out.len() as u32 - strip_at;
    let short = |t: u16, v: &[u16]| {
        let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        (t, 3u16, v.len() as u32, b)
    };
    let long = |t: u16, v: u32| (t, 4u16, 1u32, v.to_le_bytes().to_vec());
    let dbl = |t: u16, v: &[f64]| {
        let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        (t, 12u16, v.len() as u32, b)
    };
    let ents = vec![
        long(256, w),
        long(257, h),
        short(258, &[32]),
        short(259, &[1]),
        short(262, &[1]),
        long(273, strip_at),
        short(277, &[1]),
        long(278, h),
        long(279, strip_len),
        short(339, &[3]),
        dbl(33550, &[step, step, 0.0]),
        dbl(
            33922,
            &[0.0, 0.0, 0.0, lon0 - step / 2.0, lat0 + step / 2.0, 0.0],
        ),
        short(
            34735,
            &[1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4269],
        ),
    ];
    let mut entries = Vec::new();
    for (tag, typ, count, payload) in ents {
        let mut value = [0u8; 4];
        if payload.len() <= 4 {
            value[..payload.len()].copy_from_slice(&payload);
        } else {
            if out.len() % 2 == 1 {
                out.push(0);
            }
            value = (out.len() as u32).to_le_bytes();
            out.extend_from_slice(&payload);
        }
        entries.push((tag, typ, count, value));
    }
    if out.len() % 2 == 1 {
        out.push(0);
    }
    let ifd = out.len() as u32;
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (tag, typ, count, value) in entries {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&typ.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value);
    }
    out.extend_from_slice(&[0, 0, 0, 0]);
    out[4..8].copy_from_slice(&ifd.to_le_bytes());
    out
}

/// An input manifest in a fresh directory: the development configuration, the 1-degree cell
/// 30 to 31 N, 89 to 88 W with a patch of flat 100 m terrain around the obstacle, and the obstacle.
fn manifest(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-ppb-msaw-{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("tiles")).unwrap();
    let cfg = include_str!("../../oa-msaw/testdata/dev.cfg")
        .replace("alert_log_capacity = 262144", "alert_log_capacity = 4096")
        .replace("skip_log_capacity = 262144", "skip_log_capacity = 4096");
    std::fs::write(dir.join("dev.cfg"), cfg).unwrap();
    std::fs::write(
        dir.join("tiles/USGS_1_n31w089.tif"),
        geotiff(41, 41, 100.0, LAT + 0.02, LON - 0.02, 0.001),
    )
    .unwrap();
    std::fs::write(dir.join("obstacles.dat"), DOF_TEXT).unwrap();
    let path = dir.join("manifest.tsv");
    std::fs::write(
        &path,
        "OA-MSAW-INPUTS\t1\nCONFIG\tdev.cfg\nTERRAIN\ttiles\nDOF\tobstacles.dat\n",
    )
    .unwrap();
    path
}

fn row(addr: u32, sec: i64, alt_ft: f32, flags: u16) -> OutRow {
    OutRow {
        t_ns: T0 + sec * NS,
        addr,
        ident: NO_IDENT,
        ident_ns: NO_IDENT_NS,
        ident_conflict: 0,
        lat_e7: (LAT * 1e7).round() as i32,
        // The aircraft of 0xB0.... stand 0.001 degree (about 95 m) east of the others.
        lon_e7: ((LON + if addr >> 24 == 0xB0 { 0.001 } else { 0.0 }) * 1e7).round() as i32,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        pos_cov_m2: [100.0, 0.0, 100.0],
        vel_cov_m2s2: [1.0, 0.0, 1.0],
        turn_rate_rps: 0.0,
        alt_ft,
        alt_var_ft2: 100.0,
        vrate_fpm: 0.0,
        vrate_var_fps2: 0.0,
        mu_h: [1.0, 0.0],
        mu_v: [1.0, 0.0],
        flags,
    }
}

/// Aircraft standing over the obstacle at the given altitudes, for the seconds given.
fn table(aircraft: &[(u32, f32)], seconds: std::ops::RangeInclusive<i64>) -> TrackOutput {
    let mut out = output_new(10_000);
    for sec in seconds {
        for &(addr, alt) in aircraft {
            output_push(&mut out, &row(addr, sec, alt, TICK));
        }
    }
    out
}

fn params(subject: Option<u32>) -> Params {
    Params {
        h_m: 5556.0,
        v_ft: 1000.0,
        event_ns: T0 + 20 * NS,
        window_ns: 300 * NS,
        pair: None,
        subject,
        event_pos: None,
    }
}

fn truth() -> Truth {
    let ads: Vec<AdsReport> = (0..=40)
        .map(|sec| AdsReport {
            time_ns: T0 + sec * NS,
            icao: 0xA0_0001,
            lat_deg: LAT,
            lon_deg: LON,
            alt_ft: 500,
            mode_a: 0,
        })
        .collect();
    Truth::new(&ads, &BTreeMap::new(), &BTreeMap::new())
}

fn run(aircraft: &[(u32, f32)], name: &str) -> Analysis {
    let out = table(aircraft, 0..=40);
    analyse_with(
        &out,
        &truth(),
        &params(Some(0xA0_0001)),
        Some(&manifest(name)),
    )
    .unwrap()
}

// REQ: OA-PPB-013
#[test]
fn without_a_manifest_no_terrain_warning_runs() {
    let out = table(&[(0xA0_0001, 500.0)], 0..=40);
    let a = analyse(&out, &truth(), &params(Some(0xA0_0001))).unwrap();
    assert_eq!(a.msaw, None);
    assert!(a.msaw_subject.is_empty());
    assert!(!render(&a, &params(None), "x").contains("terrain warning"));
}

// REQ: OA-PPB-013
#[test]
fn a_track_below_the_terrain_floor_is_warned_once_and_one_above_it_is_not() {
    // Terrain 100 m is 328.08 ft, taken up to 329; the floor adds 500 ft of clearance: 829 ft. The pressure altitude
    // 500 ft with no altimeter setting is lowered by the 300 ft allowance to 200 ft.
    let a = run(&[(0xA0_0001, 500.0), (0xB000_0002, 9_000.0)], "below");
    let m = a.msaw.as_ref().unwrap();
    assert_eq!(m.cycles, 41);
    assert_eq!(m.last_ns, T0 + 40 * NS);
    assert_eq!((m.failed_cycles, m.failure.as_str()), (0, ""));
    assert_eq!(m.terrain_tiles, 1);
    assert_eq!(m.chart_sectors, None);
    assert_eq!(m.rows, 82);
    assert_eq!(m.evaluated, 82);
    assert_eq!(m.qnh_missing, 82);
    assert_eq!(m.no_coverage, 0);
    assert_eq!(m.rows_bad, 0);
    assert_eq!(m.episodes.len(), 1);
    let e = m.episodes[0];
    assert_eq!(e.addr, 0xA0_0001);
    assert_eq!(e.peak, 2);
    assert_eq!(e.start_ns, T0);
    assert_eq!(e.worst_floor_ft, 829);
    assert_eq!(e.worst_margin_ft, -629.0);
    assert_eq!(e.ttv_min_s, 0.0);
    assert_eq!(a.msaw_subject, vec![0]);
}

// REQ: OA-PPB-013
#[test]
fn the_altitude_at_the_floor_is_not_below_it_and_one_foot_under_is() {
    // The allowance takes 300 ft: 1,129 ft is 829 at the floor, 1,128 is 828, under it.
    let at = run(&[(0xA0_0001, 1_129.0)], "at");
    let m = at.msaw.unwrap();
    assert!(m.episodes.is_empty(), "{:?}", m.episodes);
    let under = run(&[(0xA0_0001, 1_128.0)], "under");
    let m = under.msaw.unwrap();
    assert_eq!(m.episodes.len(), 1);
    assert_eq!(m.episodes[0].worst_margin_ft, -1.0);
}

// REQ: OA-PPB-013
#[test]
fn a_track_not_holding_the_event_aircraft_is_warned_but_not_counted_as_its() {
    let a = run(&[(0xA0_0001, 1_300.0), (0xB000_0002, 500.0)], "other");
    let m = a.msaw.unwrap();
    assert_eq!(m.episodes.len(), 1);
    assert_eq!(m.episodes[0].addr, 0xB000_0002);
    assert!(a.msaw_subject.is_empty());
}

// REQ: OA-PPB-013
#[test]
fn a_manifest_that_does_not_load_is_an_error_not_a_silent_skip() {
    let out = table(&[(0xA0_0001, 500.0)], 0..=5);
    let missing = std::env::temp_dir().join("oa-ppb-msaw-absent/manifest.tsv");
    let e = analyse_with(&out, &truth(), &params(None), Some(&missing)).unwrap_err();
    assert!(!e.is_empty());
}

// REQ: OA-PPB-013
#[test]
fn the_row_of_a_fused_track_maps_flags_altitude_and_rate_as_the_session_does() {
    let mut out = output_new(10);
    let mut r = row(
        7,
        0,
        4_000.0,
        TICK | O_COAST | O_UNCERTAIN | O_IDENTITY_UNCONFIRMED,
    );
    r.vrate_fpm = -700.0;
    output_push(&mut out, &r);
    let t = msaw_track_of(&out, 0, 3.0, None).unwrap();
    assert_eq!(t.addr, 7);
    assert_eq!(t.alt_ft, 4_000.0);
    assert_eq!(t.vrate_fpm, -700.0);
    assert_eq!(
        t.flags,
        oa_msaw::F_COAST | oa_msaw::F_UNCERTAIN | oa_msaw::F_IDENTITY_UNCONFIRMED
    );
    assert_eq!(t.ground, oa_msaw::GROUND_UNKNOWN);
    assert_eq!(t.alt_age_s, 3.0);
    assert!(t.alt_change_10s_ft.is_nan() && t.ground_ft.is_nan());
    // No altitude on the row: not a number.
    let mut r = row(8, 0, f32::NAN, O_TICK);
    r.vrate_fpm = -700.0;
    output_push(&mut out, &r);
    let t = msaw_track_of(&out, 1, 3.0, None).unwrap();
    assert!(t.alt_ft.is_nan() && t.vrate_fpm.is_nan());
    // A rate whose deviation is above the limit of 5 ft/s is flagged unknown and given as a
    // descent of at least 1,000 fpm, below the rate by two deviations (6 ft/s is 360 fpm, two are 720).
    let mut r = row(9, 0, 4_000.0, TICK);
    r.vrate_fpm = -100.0;
    r.vrate_var_fps2 = 36.0;
    output_push(&mut out, &r);
    let t = msaw_track_of(&out, 2, 3.0, None).unwrap();
    assert_eq!((t.vrate_fpm, t.flags), (-1_000.0, oa_msaw::F_RATE_UNKNOWN));
    // One at the limit is known: the rate less two deviations (5 ft/s is 300 fpm, two are 600).
    let mut r = row(10, 0, 4_000.0, TICK);
    r.vrate_fpm = -100.0;
    r.vrate_var_fps2 = 25.0;
    output_push(&mut out, &r);
    let t = msaw_track_of(&out, 3, 3.0, None).unwrap();
    assert_eq!((t.vrate_fpm, t.flags), (-700.0, 0));
    // The aircraft's own descent, when it is the worse, is given with its margin.
    let t = msaw_track_of(&out, 3, 3.0, Some(-1_500)).unwrap();
    assert_eq!(t.vrate_fpm, -1_800.0);
    assert!(msaw_track_of(&out, 4, 3.0, None).is_none());
}

fn report(t_s: i64, alt_ft: i32) -> AdsReport {
    AdsReport {
        time_ns: t_s * 1_000_000_000,
        icao: 1,
        lat_deg: 0.0,
        lon_deg: 0.0,
        alt_ft,
        mode_a: oa_track::radar::NONE_CODE,
    }
}

// REQ: OA-PPB-013
#[test]
fn the_own_rate_of_an_aircraft_follows_its_reports_up_to_the_cycle_and_never_beyond() {
    let reports = [
        report(0, 5_000),
        report(1, 4_970),
        report(5, 4_850),
        report(6, 4_810),
    ];
    let mut own = OwnRates::default();
    let ns = |s: i64| s * 1_000_000_000;
    // Before four seconds of reports there is no rate; a report after the cycle is not used.
    assert_eq!(own.rate_fpm(1, &reports, ns(1)), None);
    assert_eq!(own.rate_fpm(1, &reports, ns(4)), None);
    // At 5 s: 150 ft over 5 s from the first report, 1,800 fpm.
    assert_eq!(own.rate_fpm(1, &reports, ns(5)), Some(-1_800));
    // At 6 s the newest report is 6 s on from the first: 190 ft over 6 s.
    assert_eq!(own.rate_fpm(1, &reports, ns(6)), Some(-1_900));
    // Fifteen seconds on, the newest report is older than ten seconds: none.
    assert_eq!(own.rate_fpm(1, &reports, ns(17)), None);
    assert_eq!(own.rate_fpm(2, &[], ns(5)), None);
}

fn episode(addr: u32, start: i64, end: i64, warning: Option<i64>) -> MsawRec {
    MsawRec {
        addr,
        start_ns: start,
        end_ns: end,
        caution_ns: Some(start),
        warning_ns: warning,
        peak: if warning.is_some() { 2 } else { 1 },
        lat_e7: 0,
        lon_e7: 0,
        alt_ft: 1_369.0,
        worst_margin_ft: -4_352.0,
        worst_floor_ft: 4_032,
        ttv_min_s: 0.0,
    }
}

// REQ: OA-PPB-013
#[test]
fn the_report_counts_per_hour_and_places_the_event_aircraft_against_the_event_and_the_end() {
    let hour = 3600 * NS;
    let t = T0.div_euclid(hour) * hour;
    let event = t + 600 * NS;
    let p = Params {
        event_ns: event,
        subject: Some(1),
        ..params(None)
    };
    let eps = vec![
        episode(1, event - 97 * NS, event + 50 * NS, Some(event - 30 * NS)),
        episode(2, event + 10 * NS, event + 20 * NS, None),
        episode(
            3,
            t + hour + 5 * NS,
            t + hour + 9 * NS,
            Some(t + hour + 7 * NS),
        ),
        episode(
            3,
            t + hour + 20 * NS,
            t + hour + 25 * NS,
            Some(t + hour + 21 * NS),
        ),
    ];
    let a = Analysis {
        msaw: Some(MsawSummary {
            cycles: 900,
            last_ns: event + 300 * NS,
            episodes: eps,
            ..MsawSummary::default()
        }),
        msaw_subject: vec![0],
        ..Analysis::default()
    };
    let text = render(&a, &p, "x");
    assert!(
        text.contains("episodes 4 (warning 3, caution only 1), tracks alerted 3, tracks warned 2"),
        "{text}"
    );
    assert!(
        text.contains(": 2 episodes, 1 with a warning, 1 tracks warned"),
        "{text}"
    );
    assert!(
        text.contains(": 2 episodes, 2 with a warning, 1 tracks warned"),
        "{text}"
    );
    assert!(
        text.contains("warned at all: yes") && text.contains("1 episodes;"),
        "{text}"
    );
    assert!(
        text.contains(
            "first caution 97 s before the event, 397 s before the end of the replayed tracks"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "first warning 30 s before the event, 330 s before the end of the replayed tracks"
        ),
        "{text}"
    );
    // The same warning after the event is said to be after it.
    let mut b = a.clone();
    b.msaw.as_mut().unwrap().episodes[0].warning_ns = Some(event + 40 * NS);
    assert!(
        render(&b, &p, "x").contains("first warning 40 s after the event, 260 s before the end")
    );
    // An event aircraft with no episode is not warned.
    let mut c = a.clone();
    c.msaw_subject.clear();
    let text = render(&c, &p, "x");
    assert!(text.contains("0 episodes; warned at all: no"), "{text}");
    assert!(
        text.contains("first caution never; first warning never"),
        "{text}"
    );
}

// REQ: OA-PPB-013
#[test]
fn the_msaw_option_takes_a_path_and_needs_one() {
    let a = parse(&[
        "--aircraft".into(),
        "0xA00001".into(),
        "--msaw".into(),
        "m.tsv".into(),
    ])
    .unwrap();
    assert_eq!(a.msaw, Some(PathBuf::from("m.tsv")));
    assert!(parse(&["--msaw".into()]).is_err());
    assert_eq!(parse(&[]).unwrap().msaw, None);
}

// REQ: OA-PPB-013
#[test]
fn the_altitude_clock_ages_a_track_whose_altitude_variance_only_grows() {
    let mut c = AltClock::default();
    // The first sight is fresh; a variance that does not grow is a measurement.
    assert_eq!(c.age_s(1, 100.0, 10 * NS), 0.0);
    assert_eq!(c.age_s(1, 100.0, 11 * NS), 0.0);
    assert_eq!(c.age_s(1, 90.0, 12 * NS), 0.0);
    // Three seconds of growth are three seconds of age; the age counts from the last second
    // the variance did not grow.
    assert_eq!(c.age_s(1, 101.0, 13 * NS), 1.0);
    assert_eq!(c.age_s(1, 103.0, 14 * NS), 2.0);
    assert_eq!(c.age_s(1, 106.0, 15 * NS), 3.0);
    // A measurement resets it; another track has its own clock.
    assert_eq!(c.age_s(1, 100.0, 16 * NS), 0.0);
    assert_eq!(c.age_s(2, 500.0, 16 * NS), 0.0);
}

// REQ: OA-PPB-013
#[test]
fn a_track_with_no_altitude_measurement_for_long_is_not_warned_on_its_extrapolated_altitude() {
    // The same track below the floor, but its altitude variance grows every second: its altitude
    // is 41 s old at the end, past the 30 s hold, so it is not monitored once it is older.
    let mut out = output_new(10_000);
    for sec in 0..=40i64 {
        let mut r = row(0xA0_0001, sec, 500.0, TICK);
        r.alt_var_ft2 = 100.0 + sec as f32;
        output_push(&mut out, &r);
    }
    let a = analyse_with(
        &out,
        &truth(),
        &params(Some(0xA0_0001)),
        Some(&manifest("stale")),
    )
    .unwrap();
    let m = a.msaw.unwrap();
    // Fresh to 12 s, extrapolated to 30 s (judged), stale past it (not judged): the alert opens
    // in the first 30 s and the later rows are not evaluated.
    assert_eq!(m.rows, 41);
    assert_eq!(m.evaluated, 31, "{m:?}");
    assert_eq!(m.episodes.len(), 1);
}
