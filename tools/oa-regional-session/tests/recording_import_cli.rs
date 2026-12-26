#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
use common::RunCopiedBinary;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn scratch_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "oa-recording-import-{}-{nonce}-{count}",
        std::process::id()
    ))
}

// The Unix test environment must have a compatible `strip -S` preinstalled. This helper strips
// only debug sections from the standalone test copy; the original Cargo binary is unchanged.
// The importer's 128MiB executable guard and actual-byte identity checks remain intact, and
// `strip` is not a product dependency.
fn install_importer(destination: &Path) {
    fs::copy(env!("CARGO_BIN_EXE_regional-recording-import"), destination).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(destination, fs::Permissions::from_mode(0o755)).unwrap();
        let status = Command::new("strip")
            .arg("-S")
            .arg(destination)
            .status()
            .expect("the Unix build environment provides the installed strip tool");
        assert!(
            status.success(),
            "debug sections are removed from the test copy"
        );
    }
}

fn write_oaf(path: &Path, kind: u8, sequence: u64, receipt_ns: i64, jms_ms: i64, payload: &[u8]) {
    let mut frame = vec![0u8; oa_feed::HEADER_LEN + payload.len() + oa_feed::TRAILER_LEN];
    let len =
        oa_feed::encode_frame(&mut frame, kind, 0, sequence, receipt_ns, jms_ms, payload).unwrap();
    frame.truncate(len);
    fs::write(path, frame).unwrap();
}

fn manifest_matches_supplied_window(manifest: &str, start_ns: i64, end_ns: i64) -> bool {
    let expected_start = format!("window_start_ns\t{start_ns}");
    let expected_end = format!("window_end_ns\t{end_ns}");
    let start_present = manifest.lines().any(|line| line == expected_start);
    let end_present = manifest.lines().any(|line| line == expected_end);
    start_present && end_present
}

fn adsb_row(time_ns: i64, latitude: f64, longitude: f64) -> oa_adsb::Row {
    oa_adsb::Row {
        time_ns,
        icao: 0xABCDEF,
        lat_e7: (latitude * 1.0e7) as i32,
        lon_e7: (longitude * 1.0e7) as i32,
        baro_alt_ft: 35_000,
        gs_dkt: 4500,
        track_ddeg: 900,
        vrate_fpm: 0,
        nic: 8,
        nac_p: 9,
        nac_v: 2,
        sil: 3,
        version: 2,
        source: 0,
        ..oa_adsb::ROW_EMPTY
    }
}

fn encoded_adsb_capture(
    sequence: u64,
    header_ns: i64,
    rows: &[oa_adsb::Row],
    malformed_row: Option<usize>,
) -> Vec<u8> {
    let mut reports = oa_adsb::Reports::default();
    for row in rows {
        oa_adsb::reports_push(&mut reports, row);
    }
    let mut payload = Vec::new();
    oa_adsb::encode_payload(&mut payload, &reports, 0, rows.len()).unwrap();
    if let Some(index) = malformed_row {
        let offset = oa_adsb::PAYLOAD_HEADER_LEN + index * oa_adsb::RECORD_LEN + 7;
        *payload.get_mut(offset).unwrap() = 0x7f;
    }
    let mut frame = vec![0u8; oa_feed::HEADER_LEN + payload.len() + oa_feed::TRAILER_LEN];
    let len = oa_feed::encode_frame(
        &mut frame,
        oa_feed::Kind::Message as u8,
        0,
        sequence,
        header_ns,
        header_ns / 1_000_000,
        &payload,
    )
    .unwrap();
    frame.truncate(len);
    frame
}

// REQ: OA-REG-013
#[test]
fn synthetic_oaf_import_runs_through_tracking_and_stage_contract() {
    let scratch = scratch_dir();
    fs::create_dir(&scratch).unwrap();
    let sfdps_path = scratch.join("synthetic-sfdps.oaf");
    let adsb_path = scratch.join("synthetic-adsb.oaf");
    let imported = scratch.join("imported");
    let staged = scratch.join("staged");
    let run = scratch.join("run");

    let xml = br#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="2030-01-02T03:04:08.000Z"><gufi codeSpace="urn:uuid">21111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message></ns5:MessageCollection>"#;
    let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:05.250Z").unwrap();
    let receipt_ns = receipt_ms
        .checked_mul(1_000_000)
        .unwrap()
        .checked_add(100_000)
        .unwrap();
    write_oaf(
        &sfdps_path,
        oa_feed::Kind::Message as u8,
        1,
        receipt_ns,
        receipt_ms,
        xml,
    );

    // Two valid airborne reports one second apart exercise actual tracker confirmation. Ground
    // and missing-speed rows retain their distinct exclusions; a final malformed row is
    // quarantined by exact source ordinal without discarding its healthy siblings.
    // Keep the newest accepted track report one second before the 03:04:06 issue cutoff, so this
    // test exercises current surveillance rather than the product-withheld Slow-feed mode.
    let base_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:04.000Z").unwrap();
    let base_ns = base_ms.checked_mul(1_000_000).unwrap();
    // 450 kt east advances about 0.00279 degrees of longitude here in one second.
    let first_position = adsb_row(base_ns, 41.900_000_0, -88.300_000_0);
    let second_position = adsb_row(base_ns + 1_000_000_000, 41.900_000_0, -88.297_210_0);
    let mut ground = adsb_row(receipt_ns + 200_000_000, 41.900_200_0, -88.298_000_0);
    ground.flags |= oa_adsb::F_GROUND;
    ground.baro_alt_ft = oa_adsb::NONE_I32;
    ground.gs_dkt = 100;
    // A ground flag at 300 kt contradicts itself, so the row is ground-unknown. (A row without
    // barometric altitude or velocity is a position now, so neither stands for that case.)
    let mut missing_altitude = adsb_row(receipt_ns + 400_000_000, 41.900_300_0, -88.297_000_0);
    missing_altitude.flags |= oa_adsb::F_GROUND;
    missing_altitude.baro_alt_ft = oa_adsb::NONE_I32;
    missing_altitude.gs_dkt = 3_000;
    let malformed = adsb_row(receipt_ns + 600_000_000, 41.900_400_0, -88.296_000_0);
    let frames = [
        encoded_adsb_capture(1, base_ns, &[first_position], None),
        encoded_adsb_capture(2, base_ns + 1_000_000_000, &[second_position], None),
        encoded_adsb_capture(
            3,
            receipt_ns,
            &[ground, missing_altitude, malformed],
            Some(2),
        ),
    ];
    fs::write(&adsb_path, frames.concat()).unwrap();
    let final_frame_offset = frames[..2]
        .iter()
        .try_fold(0usize, |offset, frame| offset.checked_add(frame.len()))
        .unwrap();

    // A standalone copy avoids the Cargo target hardlink failing OA-SEAL-002.
    let importer = scratch.join("regional-recording-import");
    install_importer(&importer);
    let import_result = Command::new(&importer)
        .args([
            "--adsb",
            adsb_path.to_str().unwrap(),
            "--sfdps",
            sfdps_path.to_str().unwrap(),
            "--centre",
            "ZAU1",
            "--out",
            imported.to_str().unwrap(),
        ])
        .output_retrying()
        .unwrap();
    assert!(
        import_result.status.success(),
        "{}",
        String::from_utf8_lossy(&import_result.stderr)
    );
    assert!(imported.join("COMPLETE").is_file());

    assert_imported_archive_rows(&imported, base_ns, receipt_ns, final_frame_offset);

    assert_staging_contract(&imported, &staged);

    let session = scratch.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &session).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&session, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run_result = Command::new(&session)
        .args([
            "run",
            "--input",
            imported.join("normalized.tsv").to_str().unwrap(),
            "--synthetic-model",
            "--out",
            run.to_str().unwrap(),
        ])
        .output_retrying()
        .unwrap();
    assert!(
        run_result.status.success(),
        "{}",
        String::from_utf8_lossy(&run_result.stderr)
    );
    let manifest = fs::read(run.join("manifest.tsv")).unwrap();
    let complete = fs::read_to_string(run.join("COMPLETE")).unwrap();
    assert_eq!(
        complete.trim(),
        oa_sha256::to_hex(&oa_sha256::sha256(&manifest))
    );
    // Three causal cutoffs are exported: two archive reports, then the SFDPS message.
    let first_evidence = fs::read_to_string(run.join("frame-0001.txt")).unwrap();
    assert!(first_evidence.contains("confirmed: 0"), "{first_evidence}");
    let evidence = fs::read_to_string(run.join("frame-0003.txt")).unwrap();
    assert!(evidence.contains("address: 11259375"), "{evidence}");
    let ca_stats = evidence.split("ca_stats: CycleStats {").nth(1).unwrap();
    assert!(ca_stats.contains("tracks: 1,"), "{evidence}");
    assert!(evidence.contains("ca_input_short: 0"), "{evidence}");
    assert!(evidence.contains("confirmed: 1"), "{evidence}");
    assert!(evidence.contains("tracks: ["), "{evidence}");
    fs::remove_dir_all(Path::new(&scratch)).unwrap();
}

fn assert_imported_archive_rows(
    imported: &Path,
    base_ns: i64,
    header_ns: i64,
    final_frame_offset: usize,
) {
    let normalized = fs::read_to_string(imported.join("normalized.tsv")).unwrap();
    assert!(
        normalized.lines().any(|line| line.contains("\tFLIGHT\t")),
        "{normalized}"
    );
    let position = normalized
        .lines()
        .skip(1)
        .find(|line| line.contains("\tPOS\t"))
        .unwrap();
    let fields = position.split('\t').collect::<Vec<_>>();
    // Keep source report clocks while issue time covers the later frame header.
    // Kills replacing the raw header with the rounded issue cutoff or preserving old receipts.
    let positions: Vec<_> = normalized
        .lines()
        .skip(1)
        .filter(|line| line.contains("\tPOS\t"))
        .collect();
    let position_cutoffs: Vec<i64> = positions
        .iter()
        .map(|line| line.split('\t').nth(1).unwrap().parse().unwrap())
        .collect();
    let position_sources: Vec<i64> = positions
        .iter()
        .map(|line| line.split('\t').nth(2).unwrap().parse().unwrap())
        .collect();
    let position_raw_receipts: Vec<i64> = positions
        .iter()
        .map(|line| {
            oa_regional_session::input::parse_event_line(line)
                .unwrap()
                .input_receipt_ns
        })
        .collect();
    assert_eq!(position_cutoffs, [base_ns, base_ns + 1_000_000_000]);
    assert_eq!(position_sources, [base_ns, base_ns + 1_000_000_000]);
    assert_eq!(position_raw_receipts, [base_ns, base_ns + 1_000_000_000]);
    assert_eq!(
        fields.get(5).copied(),
        Some("00000000000000000000000000000000")
    );
    assert_eq!(fields.get(6).copied(), Some("ABCDEF"));
    let provenance = fs::read_to_string(imported.join("provenance.tsv")).unwrap();
    assert!(provenance.contains(&format!("\t{base_ns}\t")));
    assert!(provenance.contains(&format!("\t{}\t", base_ns + 1_000_000_000)));
    assert!(provenance.contains(&format!("\t{header_ns}\t")));
    let counts = fs::read_to_string(imported.join("counts.tsv")).unwrap();
    // Two rows carry the ground flag: the 10 kt one is ground evidence, the 300 kt one is
    // contradicted and counted as such.
    assert!(counts.contains("adsb_ground_excluded: 2"), "{counts}");
    assert!(counts.contains("adsb_ground_contradicted: 1"), "{counts}");
    assert!(
        counts.contains("adsb_unknown_ground_refused: 0"),
        "{counts}"
    );
    assert!(
        counts.contains("adsb_unknown_gufi_positions: 2"),
        "{counts}"
    );
    assert!(counts.contains("adsb_rows_dropped: 1"), "{counts}");
    // The contradicted ground row remains a normalized ground-unknown clear; only the malformed ADS-B row
    // and refused flight row require manual handling.
    assert!(counts.contains("quarantine_records\t2"), "{counts}");
    assert!(
        counts.contains("manual_handling_required\t2\tstatus=REVIEW_REQUIRED"),
        "{counts}"
    );
    assert!(counts.contains("sfdps_rows_refused: 1"), "{counts}");
    assert!(counts.contains("sfdps_rows_decoded: 2"), "{counts}");
    let quarantine = fs::read_to_string(imported.join("quarantine.tsv")).unwrap();
    assert!(quarantine.contains("OA-REGIONAL-QUARANTINE\t1"));
    let final_frame_offset = u64::try_from(final_frame_offset).unwrap();
    let item_id = |row_locator: u32| {
        final_frame_offset
            .checked_mul(1u64 << 17)
            .and_then(|base| base.checked_add(u64::from(row_locator)))
            .unwrap()
    };
    assert!(
        quarantine.contains(&format!(
            "ITEM\tSURVEILLANCE\t0\t3\t{final_frame_offset}\t3\t{}\t64\t1\t",
            item_id(3)
        )),
        "{quarantine}"
    );
    let ground_unknown = normalized
        .lines()
        .find(|line| line.contains("\tGROUND_UNKNOWN\t"))
        .expect("missing-speed ordinary row emits a ground-unknown event");
    let unknown_event = oa_regional_session::input::parse_event_line(ground_unknown).unwrap();
    assert_eq!(unknown_event.identity.aircraft_address, 0xABCDEF);
    assert_eq!(unknown_event.source_ns, header_ns + 400_000_000);
    assert!(
        quarantine.contains("ITEM\tFLIGHT\t1\t1\t0\t2\t2\t"),
        "{quarantine}"
    );
    let manifest_text = fs::read_to_string(imported.join("manifest.tsv")).unwrap();
    assert!(manifest_text.contains("quarantine_sha256\t"));
}

fn assert_staging_contract(imported: &Path, staged: &Path) {
    let stage_result = Command::new(env!("CARGO_BIN_EXE_oa-regional-session"))
        .args([
            "stage",
            "--input",
            imported.join("normalized.tsv").to_str().unwrap(),
            "--out",
            staged.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        stage_result.status.success(),
        "{}",
        String::from_utf8_lossy(&stage_result.stderr)
    );
    let stage_report = fs::read_to_string(staged.join("session-report.tsv")).unwrap();
    assert!(stage_report.contains("STAGED_INPUT_ONLY"));
    assert!(!staged.join("COMPLETE").exists());
}

fn assert_half_open_fixture_bundle(imported: &Path, start_ns: i64, end_ns: i64) {
    const NORMALIZED_HEADER: &str = "OA-RS\t1";
    const HOUR_MANIFEST_HEADER: &str = "OA_RECORDING_HOUR_MANIFEST\t1";
    const HOUR_COMPLETE_NAME: &str = "HOUR_COMPLETE";
    const QUARANTINE_HEADER: &str = "OA-RS-QUARANTINE-AGGREGATE\t1";

    let normalized = fs::read_to_string(imported.join("normalized.tsv")).unwrap();
    let normalized_lines = normalized.lines().collect::<Vec<_>>();
    assert_eq!(normalized_lines.first().copied(), Some(NORMALIZED_HEADER));
    let event_lines = normalized_lines
        .iter()
        .filter(|line| line.starts_with("v1\t"))
        .count();
    let expected_in_window_events = 2usize;
    assert_eq!(event_lines, expected_in_window_events);

    let counts = fs::read_to_string(imported.join("counts.tsv")).unwrap();
    let expected_outside_messages = format!("outside_window_messages\t{}", 1u64);
    assert!(counts.lines().any(|line| line == expected_outside_messages));
    let provenance = fs::read_to_string(imported.join("provenance.tsv")).unwrap();
    let expected_stream_lines = 3usize;
    assert_eq!(
        provenance
            .lines()
            .filter(|line| line.starts_with("STREAM\t"))
            .count(),
        expected_stream_lines
    );
    let quarantine = fs::read_to_string(imported.join("quarantine.tsv")).unwrap();
    assert_eq!(quarantine.lines().next(), Some(QUARANTINE_HEADER));
    let manifest = fs::read_to_string(imported.join("hour-manifest.tsv")).unwrap();
    assert_eq!(manifest.lines().next(), Some(HOUR_MANIFEST_HEADER));
    // Kills putting the supplied end in the start slot while recomputing a matching bundle hash.
    assert!(manifest_matches_supplied_window(
        &manifest, start_ns, end_ns
    ));
    assert!(imported.join(HOUR_COMPLETE_NAME).is_file());
    assert!(!imported.join("COMPLETE").exists());
    let manifest_bytes = fs::read(imported.join("hour-manifest.tsv")).unwrap();
    let complete = fs::read_to_string(imported.join(HOUR_COMPLETE_NAME)).unwrap();
    assert_eq!(
        complete.trim(),
        oa_sha256::to_hex(&oa_sha256::sha256(&manifest_bytes))
    );
}

// REQ: OA-MIG-415
#[test]
fn window_import_is_half_open_streamed_and_emits_an_hour_envelope() {
    const NS_PER_HOUR: i64 = 3_600_000_000_000;
    const NS_PER_MINUTE: i64 = 60_000_000_000;
    const UTC_DAY_START_NS: i64 = 1_794_614_400_000_000_000;
    const WINDOW_HOUR: i64 = 14;

    let scratch = scratch_dir();
    fs::create_dir(&scratch).unwrap();
    let sfdps_inside = scratch.join("sfdps-inside.oaf");
    let sfdps_at_end = scratch.join("sfdps-at-end.oaf");
    let adsb_inside = scratch.join("adsb-inside.oaf");
    let imported = scratch.join("window-import");
    let importer = scratch.join("regional-recording-import");
    install_importer(&importer);

    let start_ns = UTC_DAY_START_NS + WINDOW_HOUR * NS_PER_HOUR;
    let end_ns = start_ns + NS_PER_MINUTE;
    let source_time_inside = "2026-11-14T14:00:00.000Z";
    let source_time_at_end = "2026-11-14T14:01:00.000Z";
    let xml = |timestamp: &str| {
        format!(
            r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="{timestamp}"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message></ns5:MessageCollection>"#
        )
    };
    let payload_inside = xml(source_time_inside);
    let payload_at_end = xml(source_time_at_end);
    let receipt_ms = start_ns / 1_000_000;
    write_oaf(
        &sfdps_inside,
        oa_feed::Kind::Message as u8,
        1,
        start_ns,
        receipt_ms,
        payload_inside.as_bytes(),
    );
    write_oaf(
        &sfdps_at_end,
        oa_feed::Kind::Message as u8,
        2,
        end_ns,
        end_ns / 1_000_000,
        payload_at_end.as_bytes(),
    );
    let mut reports = oa_adsb::Reports::default();
    oa_adsb::reports_push(
        &mut reports,
        &adsb_row(start_ns, 41.900_000_0, -88.300_000_0),
    );
    let mut adsb_payload = Vec::new();
    oa_adsb::encode_payload(&mut adsb_payload, &reports, 0, 1).unwrap();
    write_oaf(
        &adsb_inside,
        oa_feed::Kind::Message as u8,
        1,
        start_ns,
        receipt_ms,
        &adsb_payload,
    );

    let result = Command::new(&importer)
        .args([
            "--sfdps",
            sfdps_inside.to_str().unwrap(),
            "--sfdps",
            sfdps_at_end.to_str().unwrap(),
            "--adsb",
            adsb_inside.to_str().unwrap(),
            "--start",
            &start_ns.to_string(),
            "--end",
            &end_ns.to_string(),
            "--centre",
            "ZAU1",
            "--out",
            imported.to_str().unwrap(),
        ])
        .output_retrying()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_half_open_fixture_bundle(&imported, start_ns, end_ns);

    let incomplete_pair_output = scratch.join("missing-end");
    let incomplete_pair = Command::new(&importer)
        .args([
            "--sfdps",
            sfdps_inside.to_str().unwrap(),
            "--adsb",
            adsb_inside.to_str().unwrap(),
            "--start",
            &start_ns.to_string(),
            "--centre",
            "ZAU1",
            "--out",
            incomplete_pair_output.to_str().unwrap(),
        ])
        .output_retrying()
        .unwrap();
    assert!(!incomplete_pair.status.success());
    assert!(!incomplete_pair_output.exists());
    fs::remove_dir_all(Path::new(&scratch)).unwrap();
}

/// One ADS-B capture file of `total` distinct aircraft, one ground report each (the shortest
/// normalized row, so 100,000 of them stay under the 16 MiB session-input limit), in frames of at
/// most 50,000 rows, all received at `receipt_ns` with source times 0.5 s before it.
fn write_adsb_capture_of_aircraft(path: &Path, receipt_ns: i64, total: usize) {
    let mut bytes = Vec::new();
    let mut sequence = 0u64;
    let mut index = 0usize;
    while index < total {
        let rows = (total - index).min(50_000);
        let batch: Vec<oa_adsb::Row> = (index..index + rows)
            .map(|aircraft| {
                let mut row = adsb_row(receipt_ns - 500_000_000, 41.9, -88.3);
                row.icao = 0x0A_0000 + aircraft as u32;
                row.flags |= oa_adsb::F_GROUND;
                row.baro_alt_ft = oa_adsb::NONE_I32;
                row.gs_dkt = 100;
                row
            })
            .collect();
        sequence += 1;
        bytes.extend(encoded_adsb_capture(sequence, receipt_ns, &batch, None));
        index += rows;
    }
    fs::write(path, bytes).unwrap();
}

// Derivation: the whole-recording importer caps its output at 100,000 events
// (`MAX_RECORDING_FRAMES`), one event per ground report here. A capture of 99,999 aircraft is one under the cap and one of 100,000
// is at it: both import with the success status, the `COMPLETE` marker and an `OK` import status.
// A capture of 100,001 is one over: 100,000 events are written and the one more is counted in
// `capacity_dropped`, so the run exits with status 3 (never 0), writes `INCOMPLETE` in place of
// `COMPLETE`, and both the report and the manifest say INCOMPLETE with that count.
// REQ: OA-REG-031
#[test]
fn an_import_that_drops_events_to_the_cap_exits_incomplete_and_says_so() {
    const EPOCH_NS: i64 = 1_893_456_000_000_000_000;
    let scratch = scratch_dir();
    fs::create_dir(&scratch).unwrap();
    let importer = scratch.join("regional-recording-import");
    install_importer(&importer);
    for (total, dropped) in [(99_999usize, 0u64), (100_000, 0), (100_001, 1)] {
        let capture = scratch.join(format!("capture-{total}.oaf"));
        write_adsb_capture_of_aircraft(&capture, EPOCH_NS + 100_000_000_000, total);
        let out = scratch.join(format!("out-{total}"));
        let result = Command::new(&importer)
            .args([
                "--adsb",
                capture.to_str().unwrap(),
                "--centre",
                "ZAU1",
                "--out",
                out.to_str().unwrap(),
            ])
            .output_retrying()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(out.exists(), "{total}: {stderr}");
        let report = fs::read_to_string(out.join("counts.tsv")).unwrap();
        let manifest = fs::read_to_string(out.join("manifest.tsv")).unwrap();
        if dropped == 0 {
            assert!(result.status.success(), "{total}: {stderr}");
            assert!(out.join("COMPLETE").is_file());
            assert!(!out.join("INCOMPLETE").exists());
            assert!(report.lines().any(|line| line == "import_status\tOK"));
            assert!(manifest.lines().any(|line| line == "import_status\tOK"));
        } else {
            assert_eq!(result.status.code(), Some(3), "{total}: {stderr}");
            assert!(stderr.contains("INCOMPLETE capacity_dropped=1"), "{stderr}");
            assert!(out.join("INCOMPLETE").is_file());
            assert!(!out.join("COMPLETE").exists());
            let status = "import_status\tINCOMPLETE\tcapacity_dropped=1";
            assert!(report.lines().any(|line| line == status), "{report}");
            assert!(manifest.lines().any(|line| line == status), "{manifest}");
            assert!(report.lines().any(|line| line == "capacity_dropped\t1"));
        }
        fs::remove_file(&capture).unwrap();
    }
    fs::remove_dir_all(Path::new(&scratch)).unwrap();
}

/// Runs the window importer on one ADS-B file with a position frame at each of `seconds` after
/// the window start, each row stamped `ahead_ns` after its receipt where `late` says so.
fn run_window_import_of_positions(
    seconds: &[i64],
    late: impl Fn(usize) -> bool,
) -> (std::process::Output, PathBuf, PathBuf) {
    const START_NS: i64 = 1_794_614_400_000_000_000 + 14 * 3_600_000_000_000;
    let scratch = scratch_dir();
    fs::create_dir(&scratch).unwrap();
    let importer = scratch.join("regional-recording-import");
    install_importer(&importer);
    let mut bytes = Vec::new();
    for (index, second) in seconds.iter().enumerate() {
        let receipt_ns = START_NS + second * 1_000_000_000;
        let ahead = if late(index) { 3_000_000_000 } else { 0 };
        let row = adsb_row(receipt_ns + ahead, 41.9 + index as f64 * 0.001, -88.3);
        bytes.extend(encoded_adsb_capture(
            index as u64 + 1,
            receipt_ns,
            &[row],
            None,
        ));
    }
    let capture = scratch.join("positions.oaf");
    fs::write(&capture, bytes).unwrap();
    // The window import needs both feeds: one SFDPS message at 1 s.
    let flights = scratch.join("flights.oaf");
    let xml = r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="2026-11-14T14:00:00.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message></ns5:MessageCollection>"#;
    let flight_receipt_ns = START_NS + 1_000_000_000;
    write_oaf(
        &flights,
        oa_feed::Kind::Message as u8,
        1,
        flight_receipt_ns,
        flight_receipt_ns / 1_000_000,
        xml.as_bytes(),
    );
    let out = scratch.join("window");
    let result = Command::new(&importer)
        .args([
            "--sfdps",
            flights.to_str().unwrap(),
            "--adsb",
            capture.to_str().unwrap(),
            "--start",
            &START_NS.to_string(),
            "--end",
            &(START_NS + 600_000_000_000).to_string(),
            "--centre",
            "ZAU1",
            "--out",
            out.to_str().unwrap(),
        ])
        .output_retrying()
        .unwrap();
    (result, out, scratch)
}

// Derivation: positions at 1 s, 2 s, 70 s and 71 s into the window. The surveillance feed has no
// group from 2 s to 70 s (68 s, over the 60 s limit), so the normalized rows carry `FEED DOWN 2`
// at 2 s and `FEED UP 2` at 70 s, exactly once, and the report counts the outage. The flight feed
// (one message at 1 s) is silent for the 69 s to the 70 s group: DOWN at 1 s, no UP. Nothing was
// lost: the run exits 0, writes `HOUR_COMPLETE` and says `import_status OK`. The counts that were
// aggregated but never written are in the report by name (here all 0) and the four receipt-group
// counters that named no event are not.
// REQ: OA-REG-035, OA-REG-033
#[test]
fn a_window_import_marks_a_feed_outage_and_writes_every_refusal_count() {
    let (result, out, scratch) = run_window_import_of_positions(&[1, 2, 70, 71], |_| false);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let normalized = fs::read_to_string(out.join("normalized.tsv")).unwrap();
    let start_ns = 1_794_614_400_000_000_000i64 + 14 * 3_600_000_000_000;
    let feed_rows: Vec<(i64, String)> = normalized
        .lines()
        .filter(|line| line.contains("\tFEED\t"))
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let field = |index: usize| *fields.get(index).unwrap();
            (
                (field(1).parse::<i64>().unwrap() - start_ns) / 1_000_000_000,
                format!("{} {} {}", field(4), field(9), field(10)),
            )
        })
        .collect();
    // The single SFDPS message at 1 s is the flight feed's last data: it is silent for the 69 s
    // to the 70 s group, so it is DOWN from 1 s and, with no more data, never UP.
    assert_eq!(
        feed_rows,
        vec![
            (1, "FLIGHT DOWN 2".to_owned()),
            (2, "SURVEILLANCE DOWN 2".to_owned()),
            (70, "SURVEILLANCE UP 2".to_owned())
        ]
    );
    let report = fs::read_to_string(out.join("counts.tsv")).unwrap();
    let lines: Vec<&str> = report.lines().collect();
    assert!(lines.contains(&"adsb_feed_outages\t1"));
    assert!(lines.contains(&"sfdps_feed_outages\t1"));
    assert!(lines.contains(&"import_status\tOK"));
    for name in [
        "adsb_adsb_payload_refused",
        "adsb_adsb_rows_over_capacity",
        "adsb_adsb_output_capacity_refusals",
        "adsb_quality_cache_full",
        "adsb_nonmessage_frames_refused",
        "adsb_invalid_frame_metadata",
        "adsb_cutoff_negative_refused",
        "adsb_cutoff_zero_refused",
        "adsb_cutoff_sealed_receipt_refused",
        "adsb_cutoff_overflow_refused",
        "adsb_cutoff_sealed_issue_refused",
    ] {
        assert!(
            lines.contains(&format!("{name}\t0").as_str()),
            "{name} is written"
        );
    }
    assert!(!report.contains("receipt_groups_over_capacity"));
    assert!(!report.contains("receipt_group_events_refused"));
    assert!(out.join("HOUR_COMPLETE").is_file());
    fs::remove_dir_all(Path::new(&scratch)).unwrap();
}

// Derivation: four positions, each stamped 3 s after its receipt (over the 2 s tolerance) for the
// first 0, 2 or 3 of them. The report shows each feed's share of rows stamped after receipt:
// 0/4 (0.0%), 2/4 (50.0%, exactly half, still OK) and 3/4 (75.0%). Only the last is more than
// half: the run says INCOMPLETE for the ADS-B feed in the report and the manifest, exits 3 and
// writes `HOUR_INCOMPLETE` in place of `HOUR_COMPLETE`.
// REQ: OA-REG-034
#[test]
fn a_feed_that_loses_more_than_half_its_rows_to_source_after_receipt_is_incomplete() {
    for (late_rows, share, incomplete) in [
        (0usize, "adsb_source_after_receipt_share\t0/4\t0.0%", false),
        (2, "adsb_source_after_receipt_share\t2/4\t50.0%", false),
        (3, "adsb_source_after_receipt_share\t3/4\t75.0%", true),
    ] {
        let (result, out, scratch) =
            run_window_import_of_positions(&[1, 2, 3, 4], |index| index < late_rows);
        let stderr = String::from_utf8_lossy(&result.stderr);
        let report = fs::read_to_string(out.join("counts.tsv")).unwrap();
        let manifest = fs::read_to_string(out.join("hour-manifest.tsv")).unwrap();
        assert!(report.lines().any(|line| line == share), "{report}");
        if incomplete {
            let status = "import_status\tINCOMPLETE\tadsb_source_after_receipt_refused=3/4";
            assert_eq!(result.status.code(), Some(3), "{stderr}");
            assert!(report.lines().any(|line| line == status), "{report}");
            assert!(manifest.lines().any(|line| line == status), "{manifest}");
            assert!(report
                .lines()
                .any(|line| line.starts_with("adsb_source_after_receipt_status\tINCOMPLETE")));
            assert!(out.join("HOUR_INCOMPLETE").is_file());
            assert!(!out.join("HOUR_COMPLETE").exists());
        } else {
            assert!(result.status.success(), "{stderr}");
            assert!(report.lines().any(|line| line == "import_status\tOK"));
            assert!(out.join("HOUR_COMPLETE").is_file());
        }
        fs::remove_dir_all(Path::new(&scratch)).unwrap();
    }
}
