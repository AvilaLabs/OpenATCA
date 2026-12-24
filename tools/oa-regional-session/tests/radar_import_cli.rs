//! Importing radar with a recording (R3): the merged recording, its evidence, and a session on it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;
use common::RunCopiedBinary;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// A folder of this test's own: the tests of this file run at once in one process, and two of them
/// can read the same nanosecond, so the name also holds a count.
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

use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
use oa_asterix::{encode_block, ms_to_time128, Block, Mode3a, SourceId};

const SITES: &str = "sac\tsic\tname\tlat_deg\tlon_deg\theight_m\tperiod_s\tcoverage_nm\tbias_range_m\tbias_az_deg\n1\t0\t\t41.00000\t-88.00000\t30.0\t4.8\t200\t0.000\t0.00000\n1\t1\tORD\t42.00000\t-87.00000\t30.0\t4.8\t60\t0.000\t0.00000\n";

fn record(sac: u8, sic: u8, time_ns: i64, rho: u16) -> Cat048 {
    let ms = u32::try_from(time_ns.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
    Cat048 {
        source: SourceId { sac, sic },
        time_of_day: Some(ms_to_time128(ms)),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar { rho, theta: 4000 }),
        mode3a: Some(Mode3a {
            code: 0o1200,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: 400,
        }),
        ..Cat048::default()
    }
}

struct Fixture {
    scratch: PathBuf,
    importer: PathBuf,
    session: PathBuf,
    args: Vec<String>,
    base_ns: i64,
}

fn fixture() -> Fixture {
    let scratch = scratch_dir();
    fs::create_dir(&scratch).unwrap();
    let xml = br#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message></ns5:MessageCollection>"#;
    let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:05.250Z").unwrap();
    let receipt_ns = receipt_ms * 1_000_000 + 100_000;
    let sfdps = scratch.join("sfdps.oaf");
    write_oaf(
        &sfdps,
        oa_feed::Kind::Message as u8,
        1,
        receipt_ns,
        receipt_ms,
        xml,
    );
    let base_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:04.000Z").unwrap();
    let base_ns = base_ms * 1_000_000;
    let adsb = scratch.join("adsb.oaf");
    let frames = [
        encoded_adsb_capture(1, base_ns, &[adsb_row(base_ns, 41.9, -88.3)], None),
        encoded_adsb_capture(
            2,
            base_ns + 1_000_000_000,
            &[adsb_row(base_ns + 1_000_000_000, 41.9, -88.2972)],
            None,
        ),
    ];
    fs::write(&adsb, frames.concat()).unwrap();
    // Two sites' files: plots at 4.5 s, 5.0 s and 5.5 s after the 03:04:00 minute, one record the
    // tracker cannot take (range under 500 m), one for a SAC/SIC not in the table.
    let at = |ms: i64| base_ns + ms * 1_000_000;
    // Each file also carries the site's CAT034 north marker for its first revolution.
    let north = |sac: u8, sic: u8, t: i64| {
        let ms = u32::try_from(t.div_euclid(1_000_000).rem_euclid(86_400_000)).unwrap();
        encode_block(&Block::Cat034(vec![oa_asterix::cat034::Cat034 {
            source: SourceId { sac, sic },
            message_type: 1,
            time_of_day: Some(ms_to_time128(ms)),
            ..Default::default()
        }]))
        .unwrap()
    };
    let mut site10 = north(1, 0, at(0));
    site10.extend(
        encode_block(&Block::Cat048(vec![
            record(1, 0, at(500), 2000),
            record(1, 0, at(1_000), 2001),
            record(1, 0, at(1_500), 10),
        ]))
        .unwrap(),
    );
    fs::write(scratch.join("site-1-0.cat048"), site10).unwrap();
    let mut site11 = north(1, 1, at(0));
    site11.extend(
        encode_block(&Block::Cat048(vec![
            record(1, 1, at(1_000), 900),
            record(7, 7, at(1_200), 900),
        ]))
        .unwrap(),
    );
    fs::write(scratch.join("site-1-1.cat048"), site11).unwrap();
    fs::write(scratch.join("sites.tsv"), SITES).unwrap();
    let importer = scratch.join("regional-recording-import");
    install_importer(&importer);
    let session = scratch.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &session).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&session, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let p = |name: &str| scratch.join(name).to_str().unwrap().to_owned();
    let args = vec![
        "--adsb".into(),
        adsb.to_str().unwrap().into(),
        "--sfdps".into(),
        sfdps.to_str().unwrap().into(),
        "--centre".into(),
        "ZAU1".into(),
        "--radar-sites".into(),
        p("sites.tsv"),
        "--radar-cat048".into(),
        p("site-1-0.cat048"),
        "--radar-cat048".into(),
        p("site-1-1.cat048"),
    ];
    Fixture {
        scratch,
        importer,
        session,
        args,
        base_ns,
    }
}

fn import(f: &Fixture, out: &str, extra: &[&str]) -> std::process::Output {
    Command::new(&f.importer)
        .args(&f.args)
        .args(extra)
        .arg("--out")
        .arg(f.scratch.join(out))
        .output_retrying()
        .unwrap()
}

// REQ: OA-REG-013
#[test]
fn an_import_with_radar_writes_a_version_two_recording_bound_in_the_manifest() {
    let f = fixture();
    let r = import(&f, "imported", &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let dir = f.scratch.join("imported");
    assert!(dir.join("COMPLETE").is_file());
    let normalized = fs::read_to_string(dir.join("normalized.tsv")).unwrap();
    let merged = fs::read_to_string(dir.join("radar-recording.tsv")).unwrap();
    let sites_digest = oa_sha256::to_hex(&oa_sha256::sha256(SITES.as_bytes()));
    assert!(merged.starts_with(&format!(
        "OA-RS\t2\nRADAR_SITES\t{sites_digest}\tsites.tsv\n"
    )));
    // The recording splits back into the importer's own normalized rows and four radar rows
    // (six records: one under 500 m and one from an unknown source are not written).
    let side = oa_regional_session::radar_input::split(&merged, |name| {
        assert_eq!(name, "sites.tsv");
        Ok(fs::read(dir.join(name)).unwrap())
    })
    .unwrap();
    assert_eq!(side.core_text(), normalized);
    assert_eq!(side.row_count(), 5);
    let report = fs::read_to_string(dir.join("radar-report.tsv")).unwrap();
    for line in [
        "files\t2",
        "blocks\t4",
        "records\t7",
        "service_records\t2",
        "service_rows_written\t2",
        "rows_written\t5",
        "unknown_source\t1",
        "out_of_range\t1",
        "base_rows_dropped_surveillance\t0",
    ] {
        assert!(report.lines().any(|l| l == line), "{line}\n{report}");
    }
    // The manifest binds the recording, the report and the table by digest.
    let manifest = fs::read_to_string(dir.join("manifest.tsv")).unwrap();
    for (key, bytes) in [
        ("radar_recording_sha256", merged.as_bytes().to_vec()),
        ("radar_report_sha256", report.into_bytes()),
        ("radar_sites_sha256", SITES.as_bytes().to_vec()),
    ] {
        let line = format!("{key}\t{}", oa_sha256::to_hex(&oa_sha256::sha256(&bytes)));
        assert!(manifest.lines().any(|l| l == line), "{key}\n{manifest}");
    }
    assert!(manifest
        .lines()
        .any(|l| l == format!("radar_recording_bytes\t{}", merged.len())));
    assert!(manifest.lines().any(|l| l == "radar_sites_name\tsites.tsv"));
    // The importer's other outputs are as they are without radar.
    let plain = import_plain(&f, "plain");
    assert_eq!(
        fs::read(plain.join("normalized.tsv")).unwrap(),
        normalized.as_bytes()
    );
    assert!(!plain.join("radar-recording.tsv").exists());
    assert!(!fs::read_to_string(plain.join("manifest.tsv"))
        .unwrap()
        .contains("radar"));
    // A session on the merged recording: the frames are the frames of the plain recording.
    let a = f.scratch.join("run-plain");
    let b = f.scratch.join("run-radar");
    for (input, out) in [
        (dir.join("normalized.tsv"), &a),
        (dir.join("radar-recording.tsv"), &b),
    ] {
        let r = Command::new(&f.session)
            .args(["run", "--synthetic-model", "--input"])
            .arg(&input)
            .arg("--out")
            .arg(out)
            .output_retrying()
            .unwrap();
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    }
    let mut frames = 0;
    for entry in fs::read_dir(&a).unwrap() {
        let name = entry.unwrap().file_name();
        let n = name.to_string_lossy().to_string();
        if n.starts_with("frame-") {
            assert_eq!(
                fs::read(a.join(&name)).unwrap(),
                fs::read(b.join(&name)).unwrap(),
                "{n}"
            );
            frames += 1;
        }
    }
    assert!(frames >= 6, "{frames}");
    let radar = fs::read_to_string(b.join("radar-frames.tsv")).unwrap();
    assert!(radar.lines().last().unwrap().starts_with("END\t"));
    assert!(radar.contains("\t1\t0\tUP\t"), "{radar}");
    let _ = f.base_ns;
    fs::remove_dir_all(&f.scratch).unwrap();
}

fn import_plain(f: &Fixture, out: &str) -> PathBuf {
    let plain_args: Vec<&String> = f.args.iter().take(6).collect();
    let r = Command::new(&f.importer)
        .args(plain_args)
        .arg("--out")
        .arg(f.scratch.join(out))
        .output_retrying()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    f.scratch.join(out)
}

// REQ: OA-REG-013, OA-REG-068, OA-AUDIT-022
#[test]
fn leaving_out_adsb_removes_the_surveillance_rows_and_a_bad_table_refuses_the_import() {
    let f = fixture();
    let r = import(&f, "radar-only", &["--no-adsb"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let dir = f.scratch.join("radar-only");
    let merged = fs::read_to_string(dir.join("radar-recording.tsv")).unwrap();
    assert!(!merged.contains("\tSURVEILLANCE\t"), "{merged}");
    assert!(
        merged.contains("\tSFDPS") || merged.contains("\tFLIGHT\t"),
        "{merged}"
    );
    assert!(merged.lines().filter(|l| l.starts_with("RADAR\t")).count() == 5);
    let report = fs::read_to_string(dir.join("radar-report.tsv")).unwrap();
    assert!(
        report
            .lines()
            .any(|l| l == "base_rows_dropped_surveillance\t2"),
        "{report}"
    );
    // normalized.tsv still has the ADS-B rows.
    assert!(fs::read_to_string(dir.join("normalized.tsv"))
        .unwrap()
        .contains("\tSURVEILLANCE\t"));
    // The record of the import says what was left out, of which files, and binds what it made.
    let chain = fs::read(dir.join("import-audit.log")).unwrap();
    let chain = String::from_utf8_lossy(&chain);
    let digest = |name: &str| {
        let bytes = fs::read(dir.join(name)).unwrap();
        oa_sha256::to_hex(&oa_sha256::sha256(&bytes))
    };
    for line in [
        format!("manifest_sha256\t{}", digest("manifest.tsv")),
        format!("radar_recording_sha256\t{}", digest("radar-recording.tsv")),
        "surveillance_not_of_radar\tLEFT OUT".to_owned(),
    ] {
        assert!(chain.contains(&format!("\n{line}\n")), "{line}: {chain}");
    }
    assert!(
        chain.contains(", archive not known, there is no .source file"),
        "{chain}"
    );
    // A malformed table, a missing CAT048 file and mismatched options refuse before any output.
    fs::write(f.scratch.join("sites.tsv"), "not a table").unwrap();
    for (out, extra) in [
        ("bad-table", vec![]),
        ("bad-flag", vec!["--no-adsb", "--no-adsb"]),
    ] {
        let r = import(&f, out, &extra);
        assert!(!r.status.success(), "{out}");
        assert!(!f.scratch.join(out).exists(), "{out}: no partial output");
    }
    let r = Command::new(&f.importer)
        .args(f.args.iter().take(6))
        .args(["--no-adsb", "--out"])
        .arg(f.scratch.join("flag-alone"))
        .output_retrying()
        .unwrap();
    assert!(!r.status.success());
    assert!(String::from_utf8_lossy(&r.stderr).contains("require --radar-sites"));
    fs::remove_dir_all(&f.scratch).unwrap();
}

// REQ: OA-REG-013, OA-REG-068
#[test]
fn a_repeated_or_incomplete_radar_option_is_a_usage_error_before_any_output() {
    let f = fixture();
    let sites = f.scratch.join("sites.tsv");
    let sites = sites.to_str().unwrap();
    let cat = f.scratch.join("site-1-0.cat048");
    let cat = cat.to_str().unwrap();
    for (out, extra, said) in [
        ("two-tables", vec!["--radar-sites", sites], "usage"),
        ("two-no-adsb", vec!["--no-adsb", "--no-adsb"], "usage"),
        ("two-outs", vec!["--out", "elsewhere"], "usage"),
    ] {
        let r = import(&f, out, &extra);
        assert!(!r.status.success(), "{out}");
        assert!(String::from_utf8_lossy(&r.stderr).contains(said), "{out}");
        assert!(!f.scratch.join(out).exists(), "{out}");
    }
    // A table with no CAT048 file says so; a CAT048 file with no table says so.
    let head: Vec<&String> = f.args.iter().take(6).collect();
    for (out, tail, said) in [
        (
            "table-alone",
            vec!["--radar-sites", sites],
            "requires at least one --radar-cat048",
        ),
        (
            "files-alone",
            vec!["--radar-cat048", cat],
            "require --radar-sites",
        ),
    ] {
        let r = Command::new(&f.importer)
            .args(&head)
            .args(&tail)
            .arg("--out")
            .arg(f.scratch.join(out))
            .output_retrying()
            .unwrap();
        assert!(!r.status.success(), "{out}");
        assert!(String::from_utf8_lossy(&r.stderr).contains(said), "{out}");
        assert!(!f.scratch.join(out).exists(), "{out}");
    }
    fs::remove_dir_all(&f.scratch).unwrap();
}
