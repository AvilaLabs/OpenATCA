//! The binary refuses sealed hold-out data before it opens or lists anything.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::process::Command;

fn run(dir: &str) -> (Option<i32>, String) {
    // seal-allow: runs the built binary of this package on the test's own temp files
    let o = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(dir)
        .output()
        .unwrap();
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

// REQ: OA-FLT-023
#[test]
fn a_sealed_recording_directory_is_refused_with_exit_2() {
    for d in [
        "/nonexistent/openatca-data/scds/rec-20261119/day2-a/rec/sfdps",
        "/nonexistent/openatca-data/scds/day-20261114/../rec-20261119/day3-b",
        "/nonexistent/openatca-data/scds/stdds-20261119-holdout",
        "/nonexistent/openatca-data/scds/stdds-smoke-20261119T192936Z",
    ] {
        let (code, err) = run(d);
        assert_eq!(code, Some(2), "{d}: {err}");
        assert!(err.contains("sealed"), "{err}");
    }
}

// REQ: OA-FLT-023
#[test]
fn an_unsealed_missing_directory_is_a_failed_run_not_a_refusal() {
    let (code, err) = run("/nonexistent/openatca-data/scds/day-20261114/rec/sfdps");
    assert_eq!(code, Some(1));
    // The line is printed on this exit too.
    assert!(err.contains("sealed-window rows dropped: 0"), "{err}");
}

// REQ: OA-FLT-044
#[test]
fn audited_cli_refuses_a_backwards_window_before_creating_its_output() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("audit-backwards-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let recordings = root.join("recordings");
    std::fs::create_dir(&recordings).unwrap();
    let output = root.join("observed.tsv");

    // seal-allow: runs the built binary on a newly-created empty synthetic directory.
    let result = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&recordings)
        .args(["--from", "20", "--to", "10", "--audit-to"])
        .arg(&output)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("from_ns exceeds to_ns"));
    assert!(
        !output.exists(),
        "invalid audit windows must be refused before output creation"
    );
    let _ = std::fs::remove_dir_all(root);
}

// REQ: OA-SEAL-014
#[test]
fn a_refusal_prints_the_drop_line_and_a_stop_at_to_counts_the_frames_the_merge_dropped() {
    let (_, err) = run("/nonexistent/openatca-data/scds/stdds-20261119-holdout");
    assert!(err.contains("sealed-window rows dropped: 0"), "{err}");
    // The list's window is 2026-11-19T23:45:00Z to 2026-11-23T00:32:00Z (the listed window widened by 15 minutes). Frames received 2 s before
    // it, in it, and 1 s after it; `--to` ends the run just before the window, so the run
    // stops at the third frame, and the frame in the window is still counted.
    const FROM: i64 = 1_795_131_900_000_000_000;
    const TO: i64 = 1_795_393_920_000_000_000;
    let xml =
        r#"<?xml version="1.0"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0"/>"#;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("flight-to-cut");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut bytes = Vec::new();
    for (i, t) in [FROM - 2_000_000_000, FROM, TO + 1_000_000_000]
        .into_iter()
        .enumerate()
    {
        let mut buf = vec![0u8; xml.len() + 64];
        let n = oa_feed::encode_frame(&mut buf, 1, 0, i as u64, t, 0, xml.as_bytes()).unwrap();
        bytes.extend_from_slice(&buf[..n]);
    }
    std::fs::write(dir.join("a.oaf"), bytes).unwrap();
    // seal-allow: runs the built binary of this package on the test's own temp files
    let o = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&dir)
        .args(["--to", &(FROM - 1).to_string()])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{err}");
    assert!(err.contains("sealed-window rows dropped: 1"), "{err}");
    let report = String::from_utf8_lossy(&o.stdout);
    assert!(report.contains("frame_and_gzip_errors=0 sealed_frames=1 sealed_message_rows=0"));
}

// REQ: OA-SEAL-014
#[test]
fn a_file_that_cannot_be_opened_partway_through_the_list_keeps_the_count_of_the_files_read() {
    const FROM: i64 = 1_795_131_900_000_000_000;
    let xml =
        r#"<?xml version="1.0"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0"/>"#;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("flight-open-fails");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The first file holds one frame in the window; the second is listed and cannot be opened
    // (no permission) once the first has been read.
    let mut buf = vec![0u8; xml.len() + 64];
    let n = oa_feed::encode_frame(&mut buf, 1, 0, 0, FROM, 0, xml.as_bytes()).unwrap();
    std::fs::write(dir.join("a.oaf"), &buf[..n]).unwrap();
    std::fs::write(dir.join("b.oaf"), b"x").unwrap();
    std::fs::set_permissions(
        dir.join("b.oaf"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    // seal-allow: runs the built binary of this package on the test's own temp files
    let o = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&dir)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.contains("sealed-window rows dropped: 1"), "{err}");
}

// REQ: OA-FLT-029, OA-FLT-040
#[test]
fn normal_replay_cli_reports_held_position_and_future_message_time_rejection() {
    const GOOD: &str = r#"<?xml version="1.0" encoding="UTF-8"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightStatus fdpsFlightStatus="ACTIVE"/><enRoute><position positionTime="2030-01-02T03:04:00Z"><position><location srsName="urn:ogc:def:crs:EPSG::4326"><pos>41.9 -87.9</pos></location></position></position></enRoute></flight></message></ns5:MessageCollection>"#;
    const FUTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:20.000Z"><gufi codeSpace="urn:uuid">22222222-2222-3333-4444-555555555555</gufi><flightStatus fdpsFlightStatus="ACTIVE"/><enRoute><position positionTime="2030-01-02T03:04:00Z"><position><location srsName="urn:ogc:def:crs:EPSG::4326"><pos>42.0 -88.0</pos></location></position></position></enRoute></flight></message></ns5:MessageCollection>"#;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("flight-position-evidence");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut bytes = Vec::new();
    for (seq, payload) in [(0, GOOD), (1, FUTURE)] {
        let mut buf = vec![0u8; payload.len() + 64];
        let n = oa_feed::encode_frame(
            &mut buf,
            1,
            0,
            seq,
            1_893_553_445_000_000_000,
            0,
            payload.as_bytes(),
        )
        .unwrap();
        bytes.extend_from_slice(&buf[..n]);
    }
    std::fs::write(dir.join("a.oaf"), bytes).unwrap();
    // seal-allow: runs the built binary on these synthetic frames only.
    let out = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&dir)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(
        stdout.contains("position_evidence held=1 updates=1 capacity_refusals=0 out_of_order_ignored=0 future_message_time_ignored=1 future_position_time_ignored=0 no_position_time=0 position_stale=0 refiled_held=0 refile_capacity_refusals=0"),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn write_recording(dir: &std::path::Path, xml: &str) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let mut buf = vec![0u8; xml.len() + 64];
    let n = oa_feed::encode_frame(
        &mut buf,
        1,
        0,
        0,
        1_893_553_445_000_000_000,
        0,
        xml.as_bytes(),
    )
    .unwrap();
    std::fs::write(dir.join("a.oaf"), &buf[..n]).unwrap();
}

// REQ: OA-FLT-019
#[test]
fn a_run_with_no_rows_prints_none_for_the_lag_and_receive_extremes_not_the_sentinels() {
    // One frame whose document has no message: a frame was received, no row was decoded, so
    // there is no lag and the extremes of the fold (i64::MAX, i64::MIN) must not print.
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("flight-no-rows");
    write_recording(
        &dir,
        r#"<?xml version="1.0"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0"/>"#,
    );
    // seal-allow: runs the built binary of this package on the test's own temp files
    let o = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&dir)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("rows 0 lag_ms min none max none"), "{out}");
    // The frame arrived at 1_893_553_445 s, so its receive time is real and printed.
    assert!(
        out.contains("recv_ns first 1893553445000000000 last 1893553445000000000"),
        "{out}"
    );
    assert!(!out.contains(&i64::MAX.to_string()) && !out.contains(&i64::MIN.to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-FLT-046
#[test]
fn a_run_that_could_not_decode_every_message_is_incomplete_in_the_report_and_the_audit_footer() {
    // 4097 bare messages in one document against a row table of 4096: one is not decoded.
    let message = r#"<message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi></flight></message>"#;
    let xml = format!(
        r#"<?xml version="1.0"?><ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">{}</ns5:MessageCollection>"#,
        message.repeat(4097)
    );
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("flight-not-decoded-{}", std::process::id()));
    let dir = root.join("rec");
    write_recording(&dir, &xml);
    // seal-allow: runs the built binary of this package on the test's own temp files
    let plain = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&dir)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&plain.stdout);
    assert!(
        out.contains("messages_not_decoded 1 run_status INCOMPLETE"),
        "{out}"
    );
    let audit_file = root.join("observed.tsv");
    // seal-allow: runs the built binary of this package on the test's own temp files
    let audited = Command::new(env!("CARGO_BIN_EXE_oa-flight"))
        .arg(&dir)
        .arg("--audit-to")
        .arg(&audit_file)
        .output()
        .unwrap();
    assert!(
        audited.status.success(),
        "{}",
        String::from_utf8_lossy(&audited.stderr)
    );
    // seal-allow: reads the audit file this test just had the binary write in its temp dir
    let trace = std::fs::read_to_string(&audit_file).unwrap();
    assert!(
        trace.contains("RESULT\tstatus=INCOMPLETE\treason=messages_not_decoded\tnot_decoded=1\t"),
        "the footer must not say measurement-complete"
    );
    assert!(!trace.contains("status=measurement-complete"));
    assert!(
        trace.contains("\tnot_decoded=1\tcap_refused="),
        "COUNTS carries it"
    );
    let _ = std::fs::remove_dir_all(&root);
}
