//! The reader on synthetic lines written for these tests; no line is from a real file.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_ppb::reader::{pack_octal, read_capture, Calib, Options};
use oa_ppb::row::{parse_dms, parse_flagged, parse_row, parse_time, Kind, LineError};
use oa_track::radar::{NONE_ALT, NONE_CODE};
use std::io::Cursor;

const HEADER: &str = "Start Date and Time (UTC) of Plot/Playback File:   Jan 02 2024 00:00:00.\r\n\r\nSite Adapted Sensors and coordinates wrt reference point:\r\n                                     AAA:          X: 0.00 nm - Y: 0.00 nm\r\n                                     BBB:          X: -43.14 nm - Y: 3.50 nm\r\n                                     ADS:          X: 0.00 nm - Y: 0.00 nm\r\n\r\nSelected Reference Point:                          354844N - 0840035W\r\n\r\nStart Of Data\r\n\r\n";

/// A line of 80 fields with the given values in the named columns.
fn line(vals: &[(usize, &str)]) -> String {
    let mut f = vec![" ".to_owned(); 80];
    for (i, v) in vals {
        f[*i] = (*v).to_owned();
    }
    f.join("\t")
}

fn plot(sensor: &str, t: &str, code: &str, mc: &str, range: &str, acp: &str) -> String {
    line(&[
        (0, t),
        (1, sensor),
        (4, code),
        (6, mc),
        (11, range),
        (12, acp),
        (13, "10.000"),
        (14, "20.000"),
        (15, "R"),
        (20, "Reinforced"),
    ])
}

fn read(body: &[String], opts: &Options) -> oa_ppb::reader::Capture {
    let mut text = HEADER.to_owned();
    for l in body {
        text.push_str(l);
        text.push_str("\r\n");
    }
    read_capture(&mut Cursor::new(text.into_bytes()), opts).unwrap()
}

// REQ: OA-PPB-001
#[test]
fn a_line_is_a_plot_a_track_record_or_neither() {
    let t = "Jan 02 2024 00:00:01.250";
    let p = line(&[(0, t), (1, "AAA"), (15, "R")]);
    assert_eq!(parse_row(&p).unwrap().kind, Kind::Plot);
    let k = line(&[(0, t), (1, "AAA"), (15, "153"), (16, "Established")]);
    let row = parse_row(&k).unwrap();
    assert_eq!(row.kind, Kind::Track);
    assert_eq!(row.track_no, Some(153));
    let n = line(&[(0, t), (1, "AAA"), (15, "153")]);
    assert_eq!(parse_row(&n).unwrap().kind, Kind::Other);
    let s = line(&[(0, t), (1, "AAA"), (2, "Yes")]);
    assert_eq!(parse_row(&s).unwrap().kind, Kind::Other);
    assert_eq!(parse_row("a\tb\tc").unwrap_err(), LineError::TooShort);
    let bad = line(&[(0, "Jan 32 2030 00:00:01.250"), (15, "R")]);
    assert_eq!(parse_row(&bad).unwrap_err(), LineError::BadTime);
    // Exactly 53 fields are enough, 52 are not.
    let f53 = vec![" "; 53].join("\t").replacen(' ', t, 1);
    assert!(parse_row(&f53).is_ok());
    let f52 = vec![" "; 52].join("\t").replacen(' ', t, 1);
    assert_eq!(parse_row(&f52).unwrap_err(), LineError::TooShort);
}

// REQ: OA-PPB-001
#[test]
fn times_are_read_to_the_millisecond_and_calendar_checked() {
    // 2030-01-02 00:00:01.250 UTC.
    assert_eq!(
        parse_time("Jan 02 2024 00:00:01.250"),
        Some(1_704_153_601_250_000_000)
    );
    assert_eq!(
        parse_time("Feb 29 2028 12:00:00.000"),
        Some(1_835_438_400_000_000_000)
    );
    assert_eq!(parse_time("Feb 29 2029 12:00:00.000"), None);
    assert_eq!(parse_time("Jan 02 2024 24:00:00.000"), None);
    assert_eq!(parse_time("Jan 02 2024 00:00:00.25"), None);
    assert_eq!(parse_time("Xyz 02 2030 00:00:00.250"), None);
    assert_eq!(parse_time("Jan 02 2024 00:00:00"), None);
}

// REQ: OA-PPB-003
#[test]
fn a_code_is_four_octal_digits_with_a_v_flag() {
    assert_eq!(pack_octal(1165), Some(0o1165));
    assert_eq!(pack_octal(0), Some(0));
    assert_eq!(pack_octal(7777), Some(0o7777));
    assert_eq!(pack_octal(1185), None);
    assert_eq!(pack_octal(1198), None);
    assert_eq!(pack_octal(8000), None);
    assert_eq!(pack_octal(-1), None);
    assert_eq!(pack_octal(10_000), None);
    let f = parse_flagged("1165-V");
    assert_eq!((f.value, f.flag), (Some(1165), Some(b'V')));
    let f = parse_flagged("  -8-V");
    assert_eq!((f.value, f.flag), (Some(-8), Some(b'V')));
    let f = parse_flagged(" -I");
    assert_eq!((f.value, f.flag), (None, Some(b'I')));
    let f = parse_flagged(" ");
    assert_eq!((f.value, f.flag), (None, None));
}

// REQ: OA-PPB-005
#[test]
fn latitude_and_longitude_strings_are_degrees_minutes_seconds() {
    assert_eq!(
        parse_dms("354844N"),
        Some(35.0 + 48.0 / 60.0 + 44.0 / 3600.0)
    );
    assert_eq!(parse_dms("0840035W"), Some(-(84.0 + 35.0 / 3600.0)));
    assert_eq!(parse_dms("100000S"), Some(-10.0));
    assert_eq!(parse_dms("0000000E"), Some(0.0));
    assert_eq!(parse_dms("356044N"), None);
    assert_eq!(parse_dms("354860N"), None);
    assert_eq!(parse_dms("354844X"), None);
    assert_eq!(parse_dms("35484N"), None);
    assert_eq!(parse_dms(" "), None);
}

// REQ: OA-PPB-005
#[test]
fn the_header_names_the_sensors_and_the_reference_point() {
    let cap = read(&[], &Options::default());
    let names: Vec<&str> = cap.header.sensors.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["AAA", "BBB", "ADS"]);
    assert_eq!(cap.header.sensors[1].x_nm, -43.14);
    assert_eq!(cap.header.sensors[1].y_nm, 3.5);
    assert_eq!(cap.header.ref_lat_deg, parse_dms("354844N").unwrap());
    assert_eq!(cap.header.ref_lon_deg, parse_dms("0840035W").unwrap());
    let no_ref = HEADER.replace("Selected Reference Point:", "Other:");
    assert!(read_capture(&mut Cursor::new(no_ref.into_bytes()), &Options::default()).is_err());
    let no_data = HEADER.replace("Start Of Data", "End");
    assert!(read_capture(&mut Cursor::new(no_data.into_bytes()), &Options::default()).is_err());
    let no_sensor = HEADER.replace("X:", "Q:");
    assert!(read_capture(
        &mut Cursor::new(no_sensor.into_bytes()),
        &Options::default()
    )
    .is_err());
    let long = format!("{}{}\r\n", "x".repeat(70_000), "");
    assert!(read_capture(&mut Cursor::new(long.into_bytes()), &Options::default()).is_err());
}

// REQ: OA-PPB-002
#[test]
fn every_plot_line_is_used_or_counted_under_one_reason() {
    let t = "Jan 02 2024 00:00:01.250";
    let body = vec![
        plot("AAA", t, "1165-V", "133-V", "111.62", "1639"),
        plot("BBB", t, " -I", " -I", "50.00", "0"),
        plot("ZZZ", t, " -I", " -I", "50.00", "10"),
        plot("AAA", t, " -I", " -I", " ", "10"),
        plot("AAA", t, " -I", " -I", "0.29", "10"),
        plot("AAA", t, " -I", " -I", "324.01", "10"),
        plot("AAA", t, " -I", " -I", "50.0", " "),
        plot("AAA", t, " -I", " -I", "50.0", "4096"),
        plot("AAA", t, " -I", " -I", "50.0", "-1"),
        plot("AAA", t, " -I", " -I", "0.3", "4095"),
        plot("AAA", t, " -I", " -I", "324.0", "0"),
        line(&[(0, t), (1, "AAA"), (2, "Yes")]),
        "short".to_owned(),
        line(&[(0, "bad"), (15, "R")]),
        String::new(),
        line(&[
            (0, t),
            (1, "AAA"),
            (15, "7"),
            (16, "Established"),
            (40, "354844N"),
            (41, "0840035W"),
        ]),
        line(&[(0, t), (1, "AAA"), (15, "8"), (16, "Established")]),
    ];
    let cap = read(&body, &Options::default());
    let c = &cap.counts;
    assert_eq!(c.lines, 18);
    assert_eq!(c.blank_lines, 2);
    assert_eq!(c.unreadable_too_short, 1);
    assert_eq!(c.unreadable_bad_time, 1);
    assert_eq!(c.status_or_other, 1);
    assert_eq!(c.track_rows, 2);
    assert_eq!(c.track_rows_kept, 1);
    assert_eq!(c.track_rows_no_position, 1);
    assert_eq!(c.plot_lines, 11);
    assert_eq!(c.set_aside_unknown_sensor, 1);
    assert_eq!(c.set_aside_missing_range, 1);
    assert_eq!(c.set_aside_bad_range, 2);
    assert_eq!(c.set_aside_missing_azimuth, 1);
    assert_eq!(c.set_aside_bad_azimuth, 2);
    assert_eq!(c.plots_used, 4);
    assert_eq!(
        c.lines,
        c.blank_lines
            + c.unreadable_too_short
            + c.unreadable_bad_time
            + c.status_or_other
            + c.track_rows
            + c.plot_lines
    );
    assert_eq!(
        c.plot_lines,
        c.plots_used
            + c.set_aside_unknown_sensor
            + c.set_aside_missing_range
            + c.set_aside_bad_range
            + c.set_aside_missing_azimuth
            + c.set_aside_bad_azimuth
    );
    assert_eq!(cap.plots.len(), 4);
    assert_eq!(cap.plots[0].site, 0);
    assert_eq!(cap.plots[1].site, 1);
    assert_eq!(cap.plots[2].acp, 4095);
}

// REQ: OA-PPB-003
#[test]
fn a_code_with_another_flag_or_a_bad_digit_is_counted_and_not_offered() {
    let t = "Jan 02 2024 00:00:01.250";
    let body = vec![
        plot("AAA", t, "1165-V", "133-V", "10", "1"),
        plot("AAA", t, "1165-I", "133-I", "10", "1"),
        plot("AAA", t, "1185-V", "-8-V", "10", "1"),
        plot("AAA", t, " -I", " -I", "10", "1"),
    ];
    let cap = read(&body, &Options::default());
    let p = &cap.plots;
    assert_eq!((p[0].mode_a, p[0].alt_ft), (0o1165, 13_300));
    assert_eq!((p[1].mode_a, p[1].alt_ft), (NONE_CODE, NONE_ALT));
    assert_eq!((p[2].mode_a, p[2].alt_ft), (NONE_CODE, -800));
    assert_eq!((p[3].mode_a, p[3].alt_ft), (NONE_CODE, NONE_ALT));
    let s = &cap.counts.per_sensor[0];
    assert_eq!(s.mode_a_valid, 1);
    assert_eq!(s.mode_a_flag_not_v, 1);
    assert_eq!(s.mode_a_not_octal, 1);
    assert_eq!(s.mode_c_valid, 2);
    assert_eq!(s.mode_c_flag_not_v, 1);
}

// REQ: OA-PPB-004
#[test]
fn an_ads_sensor_plot_is_a_truth_report_not_a_radar_plot() {
    let t = "Jan 02 2024 00:00:01.250";
    let ads = |icao: &str, lat: &str| {
        line(&[
            (0, t),
            (1, "ADS"),
            (4, "5251-V"),
            (6, "128-V"),
            (11, "57.51"),
            (12, "1203"),
            (15, "R"),
            (40, lat),
            (41, "0825248W"),
            (48, icao),
            (52, "AAY972  "),
        ])
    };
    let body = vec![
        ads("0xa2679a", "353248N"),
        ads(" ", "353248N"),
        ads("0xa2679a", " "),
        plot("AAA", t, " -I", " -I", "10", "1"),
    ];
    let opts = Options {
        ads_sensors: vec!["ADS".to_owned()],
        ..Options::default()
    };
    let cap = read(&body, &opts);
    assert_eq!(cap.plots.len(), 1);
    assert_eq!(cap.ads.len(), 1);
    assert_eq!(cap.counts.ads_used, 1);
    assert_eq!(cap.counts.ads_no_icao, 1);
    assert_eq!(cap.counts.ads_no_position, 1);
    assert_eq!(cap.ads[0].icao, 0xa2_679a);
    assert_eq!(cap.ads[0].mode_a, 0o5251);
    assert_eq!(cap.ads[0].alt_ft, 12_800);
    assert_eq!(
        cap.callsigns.get(&0xa2_679a).map(String::as_str),
        Some("AAY972")
    );
    assert_eq!(cap.counts.plot_lines, 4);
    assert_eq!(cap.counts.plots_used, 1);
}

// REQ: OA-PPB-006
#[test]
fn a_plot_becomes_range_in_metres_and_azimuth_in_degrees() {
    let t = "Jan 02 2024 00:00:01.250";
    let cap = read(
        &[plot("AAA", t, "0012-V", "250-V", "100.00", "1024")],
        &Options::default(),
    );
    let r = cap.plots[0].to_radar_plot(&Calib::default());
    assert_eq!(r.range_m, 185_200.0);
    assert_eq!(r.az_deg, 90.0);
    assert_eq!(r.alt_ft, 25_000);
    assert_eq!(r.mode_a, 0o12);
    assert_eq!(r.time_ns, 1_704_153_601_250_000_000);
    let r = cap.plots[0].to_radar_plot(&Calib {
        range_m: -150.0,
        az_deg: 0.65,
        time_s: 0.0,
    });
    assert_eq!(r.range_m, 185_050.0);
    assert!((r.az_deg - 90.65).abs() < 1e-12);
    // A time offset moves the plot's stamp, by the nearest nanosecond.
    let r = cap.plots[0].to_radar_plot(&Calib {
        range_m: 0.0,
        az_deg: 0.0,
        time_s: -1.6875,
    });
    assert_eq!(r.time_ns, 1_704_153_601_250_000_000 - 1_687_500_000);
    // The offset wraps through north.
    let cap = read(
        &[plot("AAA", t, " -I", " -I", "1", "4095")],
        &Options::default(),
    );
    let r = cap.plots[0].to_radar_plot(&Calib {
        range_m: 0.0,
        az_deg: 0.5,
        time_s: 0.0,
    });
    assert!((r.az_deg - (4095.0 * 360.0 / 4096.0 + 0.5 - 360.0)).abs() < 1e-9);
}

// REQ: OA-PPB-006
#[test]
fn rows_outside_the_window_or_in_a_sealed_window_are_dropped_and_counted() {
    let body = vec![
        plot("AAA", "Jan 02 2024 00:00:01.000", " -I", " -I", "10", "1"),
        plot("AAA", "Jan 02 2024 00:00:02.000", " -I", " -I", "10", "1"),
        plot("AAA", "Jan 02 2024 00:00:03.000", " -I", " -I", "10", "1"),
        // Inside the sealed hold-out days of November 2026.
        plot("AAA", "Nov 20 2026 12:00:00.000", " -I", " -I", "10", "1"),
    ];
    let from = parse_time("Jan 02 2024 00:00:02.000");
    let to = parse_time("Jan 02 2024 00:00:03.000");
    let opts = Options {
        from_ns: from,
        to_ns: to,
        ..Options::default()
    };
    let cap = read(&body, &opts);
    assert_eq!(cap.plots.len(), 1);
    // The window test comes first, so the sealed row is counted as outside; with no window it is
    // counted as sealed.
    assert_eq!(cap.counts.outside_window, 3);
    let cap = read(&body, &Options::default());
    assert_eq!(cap.counts.sealed_window, 1);
    assert_eq!(cap.plots.len(), 3);
}

// REQ: OA-PPB-010
#[test]
fn a_track_record_keeps_its_code_and_level_and_one_that_is_not_established_is_kept_apart() {
    let t0 = "Jan 02 2024 00:00:01.000";
    let t1 = "Jan 02 2024 00:00:02.000";
    let t2 = "Jan 02 2024 00:00:04.000";
    let rec = |t: &str, no: &str, status: &str, code: &str, mc: &str| {
        line(&[
            (0, t),
            (1, "AAA"),
            (4, code),
            (6, mc),
            (15, no),
            (16, status),
            (40, "354844N"),
            (41, "0840035W"),
        ])
    };
    let body = vec![
        rec(t0, "7", "Established", "1200-V", "250-V"),
        // Thinned: within 2 s of the last kept record of the track.
        rec(t1, "7", "Established", "1200-V", "250-V"),
        rec(t2, "7", "Established", " -I", " -I"),
        rec(t0, "9", "Tentative", "1234-V", "100-V"),
        rec(t1, "9", "Tentative", "1234-V", "100-V"),
    ];
    let cap = read(&body, &Options::default());
    assert_eq!(cap.refs.len(), 2);
    assert_eq!(cap.refs[0].track_no, 7);
    assert_eq!(cap.refs[0].code, pack_octal(1200).unwrap());
    assert_eq!(cap.refs[0].alt_ft, 25_000);
    assert_eq!(cap.refs[1].code, NONE_CODE);
    assert_eq!(cap.refs[1].alt_ft, NONE_ALT);
    // The tentative track is never a reference, only a flag, and is thinned the same way.
    assert!(cap.refs.iter().all(|r| r.track_no != 9));
    assert_eq!(cap.pending_refs.len(), 1);
    assert_eq!(cap.pending_refs[0].track_no, 9);
    assert_eq!(cap.pending_refs[0].code, pack_octal(1234).unwrap());
    assert_eq!(cap.counts.track_rows_not_established, 2);
}
