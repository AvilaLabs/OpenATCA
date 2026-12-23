#![allow(clippy::expect_used)]

mod common;
use common::RunCopiedBinary;

use std::fmt::Write as _;
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

// D1/I7: isolate executable installation from every other child launch in this
// test process. Concurrent copy/spawn lifetimes can leave a copied executable
// busy; do not retry a failed spawn or weaken the executable provenance guard.
static CLI_PROCESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn writes_input_only_report_to_a_new_output_directory() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows the Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-session-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated test directory");
    let input = root.join("synthetic.tsv");
    let output = root.join("new-output");
    fs::write(&input, include_str!("../examples/synthetic-normalized.tsv"))
        .expect("write synthetic protocol input");

    let result = Command::new(env!("CARGO_BIN_EXE_oa-regional-session"))
        .arg("stage")
        .arg("--input")
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .output()
        .expect("run the local CLI binary");

    assert!(
        result.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.is_dir());
    let report =
        fs::read_to_string(output.join("session-report.tsv")).expect("read session report");
    assert!(report.contains("status\tSTAGED_INPUT_ONLY"));
    assert!(report.contains("subsystem_execution\tNOT_IMPLEMENTED"));
    fs::remove_dir_all(root).expect("remove isolated test directory");
}

#[test]
fn reports_failure_counts_and_creates_no_partial_output() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows the Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-session-failure-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated test directory");
    let input = root.join("malformed.tsv");
    let output = root.join("must-not-exist");
    let mut sample_rows = include_str!("../examples/synthetic-normalized.tsv").lines();
    let header = sample_rows.next().expect("sample has a header");
    let admitted = sample_rows.next().expect("sample has an event");
    let unexamined = sample_rows.next().expect("sample has a second event");
    // A source time after its receipt breaks the log's own time guard and still stops the stage
    // (a row that merely does not parse is set aside; see the test below).
    let late = admitted.replacen("\t1000000000\t900000000\t", "\t900000000\t1000000000\t", 1);
    assert_ne!(late, admitted);
    fs::write(
        &input,
        format!("{header}\n{admitted}\n{late}\n{unexamined}\n"),
    )
    .expect("write malformed protocol input");

    let result = Command::new(env!("CARGO_BIN_EXE_oa-regional-session"))
        .arg("stage")
        .arg("--input")
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .output()
        .expect("run the local CLI binary");

    assert!(!result.status.success());
    assert!(!output.exists());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("normalized_event_rows admitted=1 refused=1 unexamined=1 denominator=3")
    );
    fs::remove_dir_all(root).expect("remove isolated test directory");
}

// REQ: OA-REG-072
#[test]
fn stage_sets_a_row_that_does_not_parse_aside_and_reports_its_line() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows the Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-session-aside-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated test directory");
    let sample = include_str!("../examples/synthetic-normalized.tsv");
    let mut rows = sample.lines();
    let header = rows.next().expect("sample has a header");
    let first = rows.next().expect("sample has an event");
    let second = rows.next().expect("sample has a second event");
    let report_of = |name: &str, text: String| {
        let input = root.join(format!("{name}.tsv"));
        let output = root.join(format!("{name}-out"));
        fs::write(&input, text).expect("write input");
        let result = Command::new(env!("CARGO_BIN_EXE_oa-regional-session"))
            .args(["stage", "--input"])
            .arg(&input)
            .arg("--out")
            .arg(&output)
            .output()
            .expect("run the local CLI binary");
        assert!(result.status.success(), "{name}");
        fs::read_to_string(output.join("session-report.tsv")).expect("report")
    };
    let clean = report_of("clean", format!("{header}\n{first}\n{second}\n"));
    assert!(!clean.contains("rows_set_aside"));
    let dirty = report_of("dirty", format!("{header}\n{first}\nbad\n{second}\n"));
    assert!(dirty.contains("rows_set_aside\t1\nrow_set_aside\t3\tBadFieldCount\n"));
    let without_aside: String = dirty
        .lines()
        .filter(|line| !line.starts_with("rows_set_aside") && !line.starts_with("row_set_aside"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(without_aside, clean);
    fs::remove_dir_all(root).expect("remove isolated test directory");
}

// REQ: OA-REG-072
#[test]
fn stage_sets_a_line_that_is_not_utf8_aside_wherever_it_stands() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows the Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-session-utf8-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated test directory");
    let sample = include_str!("../examples/synthetic-normalized.tsv");
    let mut rows = sample.lines();
    let header = rows.next().expect("sample has a header");
    let first = rows.next().expect("sample has an event");
    let second = rows.next().expect("sample has a second event");
    let report_of = |name: &str, bytes: Vec<u8>| {
        let input = root.join(format!("{name}.tsv"));
        let output = root.join(format!("{name}-out"));
        fs::write(&input, bytes).expect("write input");
        let result = Command::new(env!("CARGO_BIN_EXE_oa-regional-session"))
            .args(["stage", "--input"])
            .arg(&input)
            .arg("--out")
            .arg(&output)
            .output()
            .expect("run the local CLI binary");
        assert!(
            result.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::read_to_string(output.join("session-report.tsv")).expect("report")
    };
    let lines = |rows: &[&[u8]], end: &[u8]| -> Vec<u8> {
        // The header's own line break is always a bare LF, which is what `stage` reads.
        let mut out = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            out.extend_from_slice(row);
            out.extend_from_slice(if index == 0 { b"\n" } else { end });
        }
        out
    };
    let without_aside = |report: &str| -> String {
        report
            .lines()
            .filter(|line| {
                !line.starts_with("rows_set_aside") && !line.starts_with("row_set_aside")
            })
            .map(|line| format!("{line}\n"))
            .collect()
    };
    let (h, a, b) = (header.as_bytes(), first.as_bytes(), second.as_bytes());
    let clean = report_of("clean", lines(&[h, a, b], b"\n"));
    let clean_crlf = report_of("clean-crlf", lines(&[h, a, b], b"\r\n"));
    let clean_first_only = report_of("clean-first", lines(&[h, a], b"\n"));
    let mut second_with_bad_end = b.to_vec();
    second_with_bad_end.push(0xFF);
    let cases: [(&str, Vec<u8>, u64, &String); 7] = [
        ("first", lines(&[h, b"\xFF\xFE", a, b], b"\n"), 2, &clean),
        ("middle", lines(&[h, a, b"\x80bad", b], b"\n"), 3, &clean),
        ("last", lines(&[h, a, b, b"bad\xF0\x9F"], b"\n"), 4, &clean),
        (
            "end-of-line",
            lines(&[h, a, &second_with_bad_end], b"\n"),
            3,
            &clean_first_only,
        ),
        ("crlf", lines(&[h, a, b"\xFF", b], b"\r\n"), 3, &clean_crlf),
        (
            "overlong",
            lines(&[h, b"\xC0\xAF", a, b"\xE0\x80\xAF", b], b"\n"),
            2,
            &clean,
        ),
        ("one-byte", lines(&[h, a, b, b"\xFF"], b"\n"), 4, &clean),
    ];
    for (name, bytes, line, expected) in cases {
        let report = report_of(name, bytes);
        let at = format!("row_set_aside\t{line}\tNotUtf8\n");
        assert!(report.contains(&at), "{name}: {report}");
        assert_eq!(without_aside(&report), without_aside(expected), "{name}");
    }
    // The overlong case sets two lines aside, 2 and 4, and counts both.
    let report = report_of(
        "overlong-two",
        lines(&[h, b"\xC0\xAF", a, b"\xE0\x80\xAF", b], b"\n"),
    );
    assert!(
        report
            .contains("rows_set_aside\t2\nrow_set_aside\t2\tNotUtf8\nrow_set_aside\t4\tNotUtf8\n"),
        "{report}"
    );
    fs::remove_dir_all(root).expect("remove isolated test directory");
}

// The session manifest of a finished run, when its bytes are not UTF-8, is refused naming the file
// and the line of the first bad byte.
// REQ: OA-REG-072
#[test]
fn a_session_manifest_that_is_not_utf8_is_refused_naming_file_and_line() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-manifest-utf8-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("isolated directory");
    let manifest = b"OA_REGIONAL_MANIFEST\t1\ninput_sha256\t00\n\xFF\n\xC0\xAF\n";
    fs::write(root.join("manifest.tsv"), manifest).expect("manifest");
    let marker = format!("{}\n", oa_sha256::to_hex(&oa_sha256::sha256(manifest)));
    fs::write(root.join("COMPLETE"), marker).expect("marker");
    assert_eq!(
        oa_regional_session::cli::verify_session_settings(&root).err(),
        Some(format!(
            "{}: line 3 is not UTF-8",
            root.join("manifest.tsv").display()
        ))
    );
    fs::remove_dir_all(root).expect("cleanup");
}

// REQ: OA-REG-008, OA-SEAL-014
#[test]
fn timed_guard_precedes_payload_interpretation_and_output_creation() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("oa-regional-seal-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("isolated directory");
    let stamp = oa_sealed::sealed_windows()
        .first()
        .expect("sealed list")
        .from_ns;
    let input = root.join("neutral.tsv");
    let output = root.join("out");
    fs::write(&input, format!("OA-RS\t1\nv1\t{stamp}\t{stamp}\tbad-sequence\tbad-source\tbad-gufi\tbad-address\tbad-centre\tbad-body\n")).expect("fake sealed-time row");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable)
        .expect("install standalone test binary");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--input"])
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .arg("--entry-audit")
        .arg(output.with_extension("entry-audit"))
        .output_retrying()
        .expect("CLI");
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("SealedTimestamp"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!output.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

// REQ: OA-REG-011, OA-REG-012, OA-REG-008
#[test]
fn explicit_synthetic_msaw_evaluates_warning_and_closes_evidence() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-msaw-cli-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("isolated directory");
    let input = root.join("synthetic-msaw.tsv");
    fs::write(&input, include_str!("../examples/synthetic-msaw.tsv"))
        .expect("public synthetic input");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable).expect("standalone binary");
    let output = root.join("out");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--synthetic-msaw", "--input"])
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .arg("--entry-audit")
        .arg(output.with_extension("entry-audit"))
        .output_retrying()
        .expect("CLI");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let second =
        fs::read_to_string(output.join("frame-0002.txt")).expect("confirmed caution evidence");
    assert!(second.contains("peak: Caution"));
    let last = fs::read_to_string(output.join("frame-0004.txt")).expect("warning evidence");
    assert!(last.contains("peak: Warning"));
    assert!(last.contains("synthetic: true"));
    let settings = fs::read_to_string(output.join("settings.tsv")).expect("settings");
    assert!(settings.contains("msaw\tPUBLIC_SYNTHETIC_FLOOR_WEATHER"));
    let manifest = fs::read(output.join("manifest.tsv")).expect("manifest");
    let complete = fs::read_to_string(output.join("COMPLETE")).expect("completion");
    assert_eq!(
        complete.trim(),
        oa_sha256::to_hex(&oa_sha256::sha256(&manifest))
    );

    // Weather admission must fail before creating output. Actual receipt cannot be
    // guessed from observation time, including when the supplied files do not exist.
    let inputs = root.join("msaw-inputs.tsv");
    fs::write(
        &inputs,
        "OA-MSAW-INPUTS\t1\nCONFIG\tmissing-config.json\nMETAR\t2000\tmissing-weather.json\n",
    )
    .expect("future weather manifest");
    let refused = root.join("refused");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--msaw-inputs"])
        .arg(&inputs)
        .arg("--input")
        .arg(&input)
        .arg("--out")
        .arg(&refused)
        .arg("--entry-audit")
        .arg(refused.with_extension("entry-audit"))
        .output_retrying()
        .expect("refused CLI");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr)
        .contains("METAR receipt is after first regional cutoff"));
    assert!(!refused.exists());
    fs::remove_dir_all(root).expect("cleanup");
}

// Mutation killed: startup weather must be checked against the first cutoff that actually
// publishes, not an earlier unmatched ground candidate that produces no frame.
// REQ: OA-REG-012
#[test]
fn unmatched_ground_before_first_frame_does_not_veto_admitted_metar() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-msaw-cutoff-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("isolated directory");
    let input = root.join("session.tsv");
    fs::write(&input, startup_weather_fixture_input()).expect("write input");
    fs::write(
        root.join("config.cfg"),
        include_str!("../../oa-msaw/testdata/dev.cfg")
            .replace("max_tracks = 8192", "max_tracks = 32")
            .replace("max_open = 4096", "max_open = 32")
            .replace("track_budget = 2048", "track_budget = 32")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 128")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 128"),
    )
    .expect("write public development MSAW config");
    fs::write(
        root.join("metar.json"),
        r#"[{"icaoId":"KMNM","receiptTime":"1970-01-01T00:00:01.500Z","obsTime":1,"reportTime":"1970-01-01T00:00:01.500Z","temp":6.1,"dewp":-0.6,"wdir":330,"wspd":9,"visib":"10+","altim":1023.8,"slp":1024.3,"qcField":14,"metarType":"METAR","rawOb":"METAR KMNM 010000Z AUTO 33009KT 10SM CLR 06/M01 A3023 RMK AO2","lat":45.126,"lon":-87.639,"elev":188,"name":"Menominee","cover":"CLR","clouds":[],"fltCat":"VFR"}]"#,
    )
    .expect("write public synthetic METAR");
    let msaw_inputs = root.join("msaw-inputs.tsv");
    fs::write(
        &msaw_inputs,
        "OA-MSAW-INPUTS\t1\nCONFIG\tconfig.cfg\nMETAR\t1500\tmetar.json\n",
    )
    .expect("write startup manifest with METAR received between candidate and frame");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable)
        .expect("install standalone test binary");
    let output = root.join("out");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--msaw-inputs"])
        .arg(&msaw_inputs)
        .arg("--input")
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .arg("--entry-audit")
        .arg(output.with_extension("entry-audit"))
        .output_retrying()
        .expect("run first-frame weather admission case");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let first_frame = fs::read_to_string(output.join("frame-0001.txt"))
        .expect("first actual frame follows unmatched phase cutoff");
    assert!(first_frame.contains("receipt_ns: 2000000000"));
    assert!(first_frame.contains("msaw: Some("));
    assert!(first_frame.contains("stats: Some("));
    let manifest = fs::read_to_string(output.join("manifest.tsv")).expect("manifest");
    assert!(manifest.contains("msaw_data_sha256\t"));
    let frame_reports = fs::read_dir(&output)
        .expect("manifest-backed frames")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "txt"))
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .collect::<Vec<_>>();
    let left = format!("addr_a: {}", 0xabc101);
    let right = format!("addr_b: {}", 0xabc102);
    let reverse_left = format!("addr_a: {}", 0xabc102);
    let reverse_right = format!("addr_b: {}", 0xabc101);
    let ca_pair_alert = frame_reports.iter().any(|frame| {
        frame
            .split("ca_open: [")
            .nth(1)
            .and_then(|alerts| alerts.split("],").next())
            .is_some_and(|alerts| {
                (alerts.contains(&left) && alerts.contains(&right))
                    || (alerts.contains(&reverse_left) && alerts.contains(&reverse_right))
            })
    });
    assert!(
        ca_pair_alert,
        "manifest-backed replay did not continue to its CA alert"
    );

    let synthetic_output = root.join("synthetic-msaw-out");
    let synthetic_result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--synthetic-msaw", "--input"])
        .arg(&input)
        .arg("--out")
        .arg(&synthetic_output)
        .arg("--entry-audit")
        .arg(synthetic_output.with_extension("entry-audit"))
        .output_retrying()
        .expect("run public synthetic MSAW warning case");
    assert!(
        synthetic_result.status.success(),
        "{}",
        String::from_utf8_lossy(&synthetic_result.stderr)
    );
    let warning = fs::read_dir(&synthetic_output)
        .expect("synthetic MSAW frames")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "txt"))
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .any(|frame| frame.contains("warning_ns: Some("));
    assert!(
        warning,
        "low synthetic target did not reach an MSAW warning"
    );
    fs::remove_dir_all(root).expect("cleanup");
}

fn startup_weather_fixture_input() -> String {
    let mut rows = vec![cli_synthetic_event(
        1_000_000_000,
        1,
        "00000000000000000000000000000000",
        "ABC103",
        "GROUND",
    )];
    for line in include_str!("../examples/synthetic-session.tsv")
        .lines()
        .skip(1)
    {
        let adjusted = adjust_cli_alert_trajectory(line);
        let mut fields = adjusted.split('\t').map(str::to_owned).collect::<Vec<_>>();
        for time_field in [1, 2] {
            let time_ns = fields
                .get(time_field)
                .expect("synthetic event timestamp field")
                .parse::<i64>()
                .expect("synthetic event timestamp");
            *fields
                .get_mut(time_field)
                .expect("synthetic event timestamp field") = (time_ns + 1_000_000_000).to_string();
        }
        rows.push(fields.join("\t"));
    }
    for receipt_ns in [2_000_000_000, 3_000_000_000, 5_000_000_000] {
        rows.push(cli_synthetic_event(
            receipt_ns,
            1,
            "00000000000000000000000000000000",
            "ABC104",
            "POS\t410000000\t-870000000\t100\t0\t0\t0",
        ));
    }
    rows.sort_by_key(|row| {
        let fields = row.split('\t').collect::<Vec<_>>();
        let receipt = fields
            .get(1)
            .expect("synthetic row receipt field")
            .parse::<i64>()
            .expect("synthetic receipt timestamp");
        let source_order = match *fields.get(4).expect("synthetic row source field") {
            "SURVEILLANCE" => 0,
            "FLIGHT" => 1,
            "ROUTE" => 2,
            _ => 3,
        };
        (receipt, source_order)
    });
    let mut surveillance_sequence = 0_u64;
    let mut source = String::from("OA-RS\t1\n");
    for row in rows {
        let mut fields = row.split('\t').map(str::to_owned).collect::<Vec<_>>();
        if fields.get(4).is_some_and(|source| source == "SURVEILLANCE") {
            surveillance_sequence += 1;
            *fields.get_mut(3).expect("synthetic row sequence field") =
                surveillance_sequence.to_string();
        }
        writeln!(source, "{}", fields.join("\t")).expect("append ordered session event");
    }
    source
}

// Mutation killed: removing the source callsign observation or one-time flight identity prevents
// the CLI consumer from producing the route-backed trajectory evidence asserted below.
// REQ: OA-REG-004, OA-REG-005, OA-REG-008
#[test]
fn full_synthetic_session_has_closed_identical_evidence_and_valid_images() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("oa-regional-closed-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("isolated directory");
    let input = root.join("synthetic.tsv");
    fs::write(&input, include_str!("../examples/synthetic-session.tsv"))
        .expect("public synthetic input");
    // Cargo hardlinks its executable into deps/. An installed standalone copy obeys the
    // same one-name sealed-path guard as every other provenance input; no guard bypass.
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable)
        .expect("install standalone test binary");
    for name in ["first", "second"] {
        let output = root.join(name);
        let result = Command::new(&executable)
            .args(["run", "--synthetic-model", "--input"])
            .arg(&input)
            .arg("--out")
            .arg(&output)
            .arg("--entry-audit")
            .arg(output.with_extension("entry-audit"))
            .output_retrying()
            .expect("CLI");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let manifest = fs::read(output.join("manifest.tsv")).expect("closed manifest");
        let complete = fs::read_to_string(output.join("COMPLETE")).expect("completion marker");
        assert_eq!(
            complete.trim(),
            oa_sha256::to_hex(&oa_sha256::sha256(&manifest))
        );
        let picture = fs::read(output.join("frame-0002.ppm")).expect("confirmed picture");
        let header = b"P6\n1200 604\n255\n";
        assert!(picture.starts_with(header));
        assert_eq!(picture.len(), header.len() + 1200 * 604 * 3);
        let evidence =
            fs::read_to_string(output.join("frame-0002.txt")).expect("confirmed evidence");
        assert!(evidence.contains("TrajectoryIssueOutput"));
        assert!(evidence.contains("ca_open: [\n"));
    }
    let first = root.join("first");
    let second = root.join("second");
    for entry in fs::read_dir(&first).expect("published files") {
        let entry = entry.expect("file");
        assert_eq!(
            fs::read(entry.path()).expect("first bytes"),
            fs::read(second.join(entry.file_name())).expect("second bytes")
        );
    }
    let before = fs::read(first.join("manifest.tsv")).expect("original");
    let rerun = Command::new(&executable)
        .args(["run", "--synthetic-model", "--input"])
        .arg(&input)
        .arg("--out")
        .arg(&first)
        .arg("--entry-audit")
        .arg(first.with_extension("entry-audit"))
        .output_retrying()
        .expect("CLI");
    assert!(!rerun.status.success());
    assert_eq!(
        before,
        fs::read(first.join("manifest.tsv")).expect("unchanged")
    );
    fs::remove_dir_all(root).expect("cleanup");
}

// Mutation killed: the run command summarizes raw source rows into u16 evidence before runtime
// classification, refusing a source-only cutoff and blocking its later valid clear and alert.
// REQ: OA-RPL-037
#[test]
fn runtime_cli_classifies_more_than_u16_source_only_phases_before_alerting_cutoff() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows the Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-wide-phase-cli-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated test directory");
    let input = root.join("synthetic.tsv");
    let output = root.join("out");
    let (source, source_only_receipt_ns, accepted_receipt_ns, expected_clear_events) =
        dense_phase_cli_input();
    fs::write(&input, source).expect("write bounded synthetic protocol input");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable)
        .expect("install standalone test binary");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--input"])
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .arg("--entry-audit")
        .arg(output.with_extension("entry-audit"))
        .output_retrying()
        .expect("run the regional CLI consumer");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut later_clear_report = None;
    let mut source_only_frame_found = false;
    for entry in fs::read_dir(&output).expect("regional output files") {
        let entry = entry.expect("output entry");
        if !entry.file_name().to_string_lossy().starts_with("frame-")
            || entry.path().extension().is_none_or(|ext| ext != "txt")
        {
            continue;
        }
        let report = fs::read_to_string(entry.path()).expect("read regional frame");
        source_only_frame_found |=
            report.contains(&format!("receipt_ns: {source_only_receipt_ns}"));
        if report.contains(&format!("receipt_ns: {accepted_receipt_ns}")) {
            later_clear_report = Some(report);
        }
    }
    assert!(!source_only_frame_found);
    let report = later_clear_report.expect("whole-second accepted cutoff is published");
    assert!(report.contains(&format!("clear_events: {expected_clear_events}")));
    let open_alerts = report
        .split("ca_open: [")
        .nth(1)
        .and_then(|section| section.split("],").next())
        .expect("CA open section is present");
    assert!(!open_alerts.trim().is_empty());
    fs::remove_dir_all(root).expect("remove isolated test directory");
}

fn dense_phase_cli_input() -> (String, i64, i64, u64) {
    let source_only_receipt_ns = 9_500_000_000;
    let accepted_receipt_ns = 10_000_000_000;
    let phase_count = usize::from(u16::MAX) + 1;
    let mut source = String::from("OA-RS\t1\n");
    let mut expected_clear_events = None;
    for line in include_str!("../examples/synthetic-session.tsv")
        .lines()
        .skip(1)
    {
        if line.starts_with("v1\t9000000000\t") && line.contains("\tROUTE\t") {
            writeln!(
                source,
                "{}",
                cli_synthetic_event(
                    9_000_000_000,
                    12,
                    "00000000000000000000000000000000",
                    "ABC101",
                    "GROUND"
                )
            )
            .expect("append ground row");
        }
        if line.starts_with("v1\t9500000000\t") {
            for offset in 0..phase_count {
                let sequence = 13_u64 + u64::try_from(offset).expect("phase offset fits");
                writeln!(
                    source,
                    "{}",
                    cli_synthetic_event(
                        source_only_receipt_ns,
                        sequence,
                        "00000000000000000000000000000000",
                        "ABC103",
                        "GROUND_UNKNOWN",
                    )
                )
                .expect("append unmatched phase candidate");
            }
            continue;
        }
        if line.starts_with("v1\t10000000000\t") && line.contains("\tFLIGHT\t") {
            let clear_rows = [cli_synthetic_event(
                accepted_receipt_ns,
                13_u64 + u64::try_from(phase_count).expect("phase count fits"),
                "00000000000000000000000000000000",
                "ABC101",
                "GROUND_UNKNOWN",
            )];
            expected_clear_events = Some(
                u64::try_from(
                    clear_rows
                        .iter()
                        .filter(|row| row.ends_with("\tGROUND_UNKNOWN"))
                        .count(),
                )
                .expect("fixture clear rows fit the audit counter"),
            );
            for row in &clear_rows {
                writeln!(source, "{row}").expect("append valid clear");
            }
            let sequence = 14_u64 + u64::try_from(phase_count).expect("phase count fits");
            writeln!(
                source,
                "{}",
                cli_synthetic_event(
                    accepted_receipt_ns,
                    sequence,
                    "00000000000000000000000000000001",
                    "ABC101",
                    "POS\t410000000\t-869961000\t10000\t20000\t0\t0\tCALLSIGN\tABC101",
                )
            )
            .expect("append first alerting position");
            writeln!(
                source,
                "{}",
                cli_synthetic_event(
                    accepted_receipt_ns,
                    sequence + 1,
                    "00000000000000000000000000000002",
                    "ABC102",
                    "POS\t410000000\t-869939000\t10000\t-20000\t0\t0",
                )
            )
            .expect("append second alerting position");
        }
        let adjusted = adjust_cli_alert_trajectory(line);
        writeln!(source, "{adjusted}").expect("append existing fixture row");
    }
    let generated_phase_rows = source
        .lines()
        .filter(|line| {
            line.contains(&format!("\t{source_only_receipt_ns}\t"))
                && line.ends_with("\tGROUND_UNKNOWN")
        })
        .count();
    assert_eq!(generated_phase_rows, phase_count);
    let expected_clear_events = expected_clear_events.expect("fixture contains a valid clear");
    (
        source,
        source_only_receipt_ns,
        accepted_receipt_ns,
        expected_clear_events,
    )
}

fn adjust_cli_alert_trajectory(line: &str) -> String {
    if line.starts_with("v1\t2000000000\t") {
        line.replace("\t10000\t100000\t0\t0", "\t10000\t50000\t0\t0")
            .replace("\t10000\t-100000\t0\t0", "\t10000\t-50000\t0\t0")
    } else if line.starts_with("v1\t4000000000\t") {
        line.replace("\t-869964000\t", "\t-869976000\t")
            .replace("\t-869936000\t", "\t-869924000\t")
            .replace("\t10000\t100000\t0\t0", "\t10000\t50000\t0\t0")
            .replace("\t10000\t-100000\t0\t0", "\t10000\t-50000\t0\t0")
    } else if line.starts_with("v1\t5000000000\t") {
        line.replace("\t-869952000\t", "\t-869970000\t")
            .replace("\t-869948000\t", "\t-869930000\t")
            .replace("\t10000\t100000\t0\t0", "\t10000\t20000\t0\t0")
            .replace("\t10000\t-100000\t0\t0", "\t10000\t-20000\t0\t0")
    } else if line.starts_with("v1\t8000000000\t") {
        line.replace("\t-869916000\t", "\t-869964600\t")
            .replace("\t-869984000\t", "\t-869935400\t")
            .replace("\t10000\t100000\t0\t0", "\t10000\t20000\t0\t0")
            .replace("\t10000\t-100000\t0\t0", "\t10000\t-20000\t0\t0")
    } else {
        line.to_owned()
    }
}

fn cli_synthetic_event(
    receipt_ns: i64,
    sequence: u64,
    gufi: &str,
    address: &str,
    payload: &str,
) -> String {
    format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tSURVEILLANCE\t{gufi}\t{address}\tZAU1\t{payload}"
    )
}

// REQ: OA-REG-019, OA-REG-020
#[test]
fn explicit_recorded_peak_profile_is_persisted_and_publishes_bound_frames() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock follows the Unix epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-regional-recorded-profile-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create isolated test directory");
    let input = root.join("synthetic.tsv");
    fs::write(&input, include_str!("../examples/synthetic-session.tsv"))
        .expect("public synthetic input");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable)
        .expect("install standalone test binary");
    let output = root.join("recorded-profile");
    let result = Command::new(&executable)
        .args([
            "run",
            "--synthetic-model",
            "--profile",
            "recorded-peak-rendered",
            "--input",
        ])
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .arg("--entry-audit")
        .arg(output.with_extension("entry-audit"))
        .output_retrying()
        .expect("run the explicit recorded profile");
    assert!(
        result.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let settings = fs::read_to_string(output.join("settings.tsv")).expect("profile settings");
    for line in [
        "profile\tRECORDED_PEAK_RENDERED_V1",
        "tracks\t4096",
        "flights\t4096",
        "max_total_events\t10000000",
        "max_open_alerts\t1048576",
        "max_candidate_pairs\t8388608",
        "render_scope\ttrue",
    ] {
        assert!(
            settings.lines().any(|actual| actual == line),
            "missing {line}"
        );
    }
    assert_eq!(
        oa_regional_session::cli::verify_session_settings(&output)
            .expect("consume settings bound by the persisted manifest"),
        settings.as_bytes()
    );
    let manifest = fs::read(output.join("manifest.tsv")).expect("manifest");
    let complete = fs::read_to_string(output.join("COMPLETE")).expect("completion marker");
    assert_eq!(
        complete.trim(),
        oa_sha256::to_hex(&oa_sha256::sha256(&manifest))
    );
    assert!(output.join("frame-0002.ppm").is_file());
    fs::write(output.join("settings.tsv"), b"profile\tchanged\n").expect("tamper settings");
    assert!(oa_regional_session::cli::verify_session_settings(&output).is_err());
    fs::remove_dir_all(root).expect("cleanup");
}

// A row that does not parse (over-length route text, a bad field, an unknown keyword) is set aside
// by line number and the run goes on; the other flights' pictures match a run without it. The
// log's own structure (header, order) still stops a run.
// REQ: OA-REG-072
#[test]
fn unparseable_rows_are_set_aside_and_the_run_continues() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("oa-regional-badrow-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("isolated directory");
    let clean_text = include_str!("../examples/synthetic-session.tsv");
    let mut lines = clean_text.lines();
    let header = lines.next().expect("header");
    let long_route = format!(
        "v1\t1000000000\t900000000\t1\tROUTE\t00000000000000000000000000000385\tABC123\tZAU1\tFILED_ROUTE\tPLAN90100001\tDEST01\t{}",
        "X".repeat(1100)
    );
    let mut dirty = format!("{header}\n{long_route}\nbad\nv1\tnonsense\n");
    for line in lines {
        dirty.push_str(line);
        dirty.push('\n');
    }
    let clean = root.join("clean.tsv");
    let dirty_path = root.join("dirty.tsv");
    fs::write(&clean, clean_text).expect("clean input");
    fs::write(&dirty_path, &dirty).expect("dirty input");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable).expect("install binary");
    for (name, input) in [("clean-out", &clean), ("dirty-out", &dirty_path)] {
        let result = Command::new(&executable)
            .args(["run", "--synthetic-model", "--input"])
            .arg(input)
            .arg("--out")
            .arg(root.join(name))
            .arg("--entry-audit")
            .arg(root.join(format!("{name}.audit")))
            .output_retrying()
            .expect("CLI");
        assert!(
            result.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let first = fs::read_to_string(root.join("dirty-out/frame-0001.txt")).expect("first frame");
    assert!(first.contains("REFUSED LINE 2 INPUT INVALID +2"), "{first}");
    let mut compared = 0;
    for entry in fs::read_dir(root.join("clean-out")).expect("frames") {
        let name = entry.expect("entry").file_name();
        let name = name.to_string_lossy().into_owned();
        if name.ends_with(".ppm") && name != "frame-0001.ppm" {
            assert_eq!(
                fs::read(root.join("clean-out").join(&name)).expect("clean"),
                fs::read(root.join("dirty-out").join(&name)).expect("dirty"),
                "{name}"
            );
            compared += 1;
        }
    }
    assert!(compared > 0);
    fs::remove_dir_all(root).expect("cleanup");
}

// A line that is not UTF-8 is set aside like any other row that does not parse: by its line
// number on the strip, and the run goes on with the other rows read as before.
// REQ: OA-REG-072
#[test]
fn a_line_that_is_not_utf8_is_set_aside_and_the_run_continues() {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("oa-regional-utf8-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("isolated directory");
    let clean_text = include_str!("../examples/synthetic-session.tsv");
    let rows: Vec<&str> = clean_text.lines().collect();
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable).expect("install binary");
    let run = |name: &str, bytes: &[u8]| {
        let input = root.join(format!("{name}.tsv"));
        fs::write(&input, bytes).expect("input");
        let result = Command::new(&executable)
            .args(["run", "--synthetic-model", "--input"])
            .arg(&input)
            .arg("--out")
            .arg(root.join(format!("{name}-out")))
            .arg("--entry-audit")
            .arg(root.join(format!("{name}.audit")))
            .output_retrying()
            .expect("CLI");
        assert!(
            result.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    run("clean", clean_text.as_bytes());
    let strips = |name: &str| -> String {
        let mut all = String::new();
        for entry in fs::read_dir(root.join(format!("{name}-out"))).expect("frames") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|ext| ext == "txt")
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("frame-"))
            {
                all.push_str(&fs::read_to_string(path).expect("frame text"));
            }
        }
        all
    };
    // The bad line goes first (line 2), in the middle and last, and the clean rows around it
    // are read as they are in the clean run.
    for (name, at, bad) in [
        ("first", 2, &b"\xFF\xFE"[..]),
        ("middle", 4, &b"x\xC0\xAFy"[..]),
        ("last", rows.len() + 1, &b"row\xE2\x82"[..]),
    ] {
        let mut bytes = Vec::new();
        for (index, line) in rows.iter().enumerate() {
            if index + 1 == at {
                bytes.extend_from_slice(bad);
                bytes.extend_from_slice(b"\n");
            }
            bytes.extend_from_slice(line.as_bytes());
            bytes.push(b'\n');
        }
        if at > rows.len() {
            bytes.extend_from_slice(bad);
            bytes.push(b'\n');
        }
        run(name, &bytes);
        let text = strips(name);
        assert!(
            text.contains(&format!("REFUSED LINE {at} INPUT INVALID")),
            "{name}"
        );
        // The same frames as the clean run, but for the strip the refusal is on.
        let clean_files: Vec<String> = fs::read_dir(root.join("clean-out"))
            .expect("frames")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .filter(|file| file.starts_with("frame-") && file.ends_with(".ppm"))
            .collect();
        assert!(!clean_files.is_empty());
        let same = clean_files
            .iter()
            .filter(|file| {
                fs::read(root.join("clean-out").join(file)).expect("clean")
                    == fs::read(root.join(format!("{name}-out")).join(file)).expect("frame")
            })
            .count();
        assert!(same + 1 >= clean_files.len(), "{name}: {same}");
    }
    fs::remove_dir_all(root).expect("cleanup");
}

/// Runs the recorded-session CLI on `input` text and returns the directory holding `out/`.
fn run_session_text(tag: &str, input: &str) -> std::path::PathBuf {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("oa-regional-{tag}-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).expect("isolated directory");
    let input_path = root.join("input.tsv");
    fs::write(&input_path, input).expect("input");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable).expect("install binary");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model", "--input"])
        .arg(&input_path)
        .arg("--out")
        .arg(root.join("out"))
        .arg("--entry-audit")
        .arg(root.join("entry.audit"))
        .output_retrying()
        .expect("CLI");
    assert!(
        result.status.success(),
        "{tag}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    root
}

// The rows set aside are listed up to a bound and counted beyond it; a count that is not zero
// takes the first place on the strip, and a row set aside between two receipt groups shows in the
// frame of the group after it.
// REQ: OA-REG-072
#[test]
fn set_aside_rows_beyond_the_listed_bound_are_counted_and_a_row_between_groups_shows_in_its_frame()
{
    let clean = include_str!("../examples/synthetic-session.tsv");
    let mut lines = clean.lines();
    let header = lines.next().expect("header");
    // 129 bad rows ahead of the first group: 128 listed, one only counted.
    let mut over = format!("{header}\n");
    for _ in 0..129 {
        over.push_str("bad\n");
    }
    for line in lines {
        over.push_str(line);
        over.push('\n');
    }
    let root = run_session_text("aside-bound", &over);
    let first = fs::read_to_string(root.join("out/frame-0001.txt")).expect("first frame");
    assert!(
        first.contains("REFUSED LINE ? INPUT INVALID +128"),
        "{first}"
    );
    fs::remove_dir_all(root).expect("cleanup");
    // A bad row after the first row of the third receipt group (file line 19) is line 20 and
    // belongs to the two groups already closed: it shows in frame 3, not before or after.
    let mut between = String::new();
    for (index, line) in clean.lines().enumerate() {
        between.push_str(line);
        between.push('\n');
        if index + 1 == 19 {
            between.push_str("bad\n");
        }
    }
    let root = run_session_text("aside-between", &between);
    let shown = |n: u32| {
        fs::read_to_string(root.join(format!("out/frame-{n:04}.txt")))
            .expect("frame")
            .contains("REFUSED LINE 20 INPUT INVALID")
    };
    assert_eq!((shown(2), shown(3), shown(4)), (false, true, false));
    fs::remove_dir_all(root).expect("cleanup");
}
