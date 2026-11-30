#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn scratch_dir() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "oa-recording-import-{}-{nonce}",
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
        .output()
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
        .output()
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
        .output()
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
        .output()
        .unwrap();
    assert!(!incomplete_pair.status.success());
    assert!(!incomplete_pair_output.exists());
    fs::remove_dir_all(Path::new(&scratch)).unwrap();
}
