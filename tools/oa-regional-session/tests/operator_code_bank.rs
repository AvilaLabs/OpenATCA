//! The beacon code bank at the operated console (OA-FLT-065): `--code-bank FILE`, the code a
//! controller reads when selecting a flight, the refused count on the console row, the start
//! refusals, and a session rebuilt from its input log and the same file. Off, a session is the
//! session it was.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::ModelSource;
use oa_regional_session::operator::{
    parse_args, replay_input_log_with_files, run_script_session_with_files, ConsoleFiles,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_path(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    std::env::temp_dir().join(format!(
        "oa-regional-console-code-bank-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn bank_file(text: &[u8]) -> PathBuf {
    let path = temp_path("bank");
    fs::write(&path, text).unwrap();
    path
}

/// One code for the example recording's two flights.
const ONE_CODE: &[u8] = b"RANGE 4001 4001\n";
const SCRIPT: &str = "NEXT\nNEXT\nSELECT ABC101\nSELECT ABC102\nQUIT\n";

/// The example recording up to its second cutoff, with the callsign and identity of ABC102 filed
/// as ABC101's are, so both flights can be selected.
fn recording() -> String {
    let text = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/synthetic-session.tsv"),
    )
    .unwrap();
    let mut out = String::new();
    for line in text.lines() {
        let time: i64 = line
            .split('\t')
            .nth(1)
            .map_or(0, |t| t.parse().unwrap_or(0));
        if time > 2_000_000_000 {
            continue;
        }
        out.push_str(line);
        // ABC102's positions carry no callsign in the example; the join to its identity needs one.
        if line.contains("\tSURVEILLANCE\t00000000000000000000000000000002\t")
            && line.contains("\tPOS\t")
        {
            out.push_str("\tCALLSIGN\tABC102");
        }
        out.push('\n');
        if line.contains("\tFLIGHT\tIDENTITY\tABC101\t") {
            out.push_str("v1\t1000000000\t1000000000\t10\tFLIGHT\t00000000000000000000000000000002\tABC102\tZAU1\tFLIGHT\tIDENTITY\tABC102\tKAAA\tKBBB\n");
        }
    }
    out
}

fn run(bank: Option<&Path>) -> Result<(String, PathBuf, PathBuf), String> {
    let input = temp_path("input");
    fs::write(&input, recording()).unwrap();
    let script = temp_path("script");
    fs::write(&script, SCRIPT).unwrap();
    let (output, log) = (temp_path("out"), temp_path("log"));
    let files = ConsoleFiles {
        sector_config: None,
        code_bank: bank,
        ..ConsoleFiles::default()
    };
    let result = run_script_session_with_files(
        &input,
        &output,
        &ModelSource::Synthetic,
        &script,
        Some(&log),
        None,
        &files,
    );
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&script);
    result?;
    let journal = fs::read_to_string(output.join("operator.tsv")).unwrap();
    Ok((journal, output, log))
}

fn console_rows(journal: &str) -> Vec<String> {
    journal
        .lines()
        .filter(|line| line.starts_with("CONSOLE\t"))
        .map(|line| line.split('\t').nth(4).unwrap().to_owned())
        .collect()
}

fn args(rest: &[&str]) -> Result<oa_regional_session::operator::ConsoleOptions, String> {
    let mut all: Vec<String> = [
        "--synthetic-model",
        "--input",
        "i",
        "--out",
        "o",
        "--script",
        "s",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    all.extend(rest.iter().map(|s| (*s).to_owned()));
    parse_args(&all)
}

// Derivation: the bank holds one code, 4001. The first flight of the example (ABC101) is given it
// and reads CODE 4001. The second (ABC102) finds every code held: each of its four rows asks, and
// it is one flight, so the row says NO CODE 1 FLIGHT once, not four requests. Selecting it reads
// NO CODE with the reason. Nothing says a code was sent to anyone.
// REQ: OA-FLT-065
#[test]
fn a_controller_reads_a_flights_code_and_sees_a_refusal_on_the_row() {
    let bank = bank_file(ONE_CODE);
    let (journal, output, log) = run(Some(&bank)).expect("the session runs");
    let rows = console_rows(&journal);
    assert_eq!(
        rows,
        [
            "SELECT 00ABC101 CODE 4001 | NO CODE 1 FLIGHT",
            "SELECT 00ABC102 NO CODE: EVERY ISSUABLE CODE IS HELD | NO CODE 1 FLIGHT"
        ]
    );
    assert!(
        rows.iter().all(|r| !r.to_uppercase().contains("SENT")),
        "{rows:#?}"
    );
    // The replay from the log and the same file matches; without the file or with another it is
    // refused by name at record 28.
    let evidence = PathBuf::from(format!("{}.evidence", log.display()));
    let same = ConsoleFiles {
        sector_config: None,
        code_bank: Some(&bank),
        ..ConsoleFiles::default()
    };
    let report =
        replay_input_log_with_files(&log, &ModelSource::Synthetic, Some(&evidence), None, &same)
            .expect("the replay matches");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let none = replay_input_log_with_files(
        &log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &ConsoleFiles::default(),
    );
    assert!(none.unwrap_err().contains("differs"));
    let other = bank_file(b"RANGE 4001 4002\n");
    let other_files = ConsoleFiles {
        sector_config: None,
        code_bank: Some(&other),
        ..ConsoleFiles::default()
    };
    let wrong = replay_input_log_with_files(
        &log,
        &ModelSource::Synthetic,
        Some(&evidence),
        None,
        &other_files,
    );
    assert!(wrong.unwrap_err().contains("differs"));
    for file in [&bank, &other, &log, &evidence] {
        let _ = fs::remove_file(file);
    }
    let _ = fs::remove_dir_all(&output);
}

// With no file the console row carries no code and no notice, the log has no record 28, and the
// session is the one the flag-less console always ran.
// REQ: OA-FLT-065
#[test]
fn without_the_file_the_session_has_no_code_row_and_no_record() {
    let (journal, output, log) = run(None).expect("the session runs");
    let rows = console_rows(&journal);
    assert!(rows.iter().all(|r| !r.contains("CODE")), "{rows:#?}");
    let evidence = fs::read_to_string(format!("{}.evidence", log.display())).unwrap();
    assert!(!evidence.contains("code bank"), "{evidence}");
    let _ = fs::remove_file(&log);
    let _ = fs::remove_file(format!("{}.evidence", log.display()));
    let _ = fs::remove_dir_all(&output);
}

// A missing file, an oversized one, one that is not text, and each bad line stop the start with
// the reason, before any output is made.
// REQ: OA-FLT-065
#[test]
fn a_bad_bank_file_stops_the_start_with_its_reason() {
    let missing = temp_path("missing");
    assert!(run(Some(&missing)).is_err());
    let cases: [(&[u8], &str); 4] = [
        (&[0xFF, 0xFE], "code bank line 1 is not UTF-8"),
        (b"\n\nRANGE 4001\n", "code bank line 3 is not blank"),
        (
            b"RANGE 4001 4000\n",
            "code bank line 1 has a low code above",
        ),
        (b"", "code bank has no code that can be issued"),
    ];
    for (bytes, reason) in cases {
        let file = bank_file(bytes);
        let error = run(Some(&file)).unwrap_err();
        assert!(error.contains(reason), "{error}");
        let _ = fs::remove_file(&file);
    }
    let big = bank_file(&vec![b'#'; 2049]);
    let error = run(Some(&big)).unwrap_err();
    assert!(error.contains("input exceeds byte limit"), "{error}");
    let _ = fs::remove_file(&big);
}

// REQ: OA-FLT-065
#[test]
fn the_console_takes_code_bank_once() {
    assert_eq!(
        args(&["--code-bank", "b"]).unwrap().code_bank,
        Some(PathBuf::from("b"))
    );
    assert!(args(&[]).unwrap().code_bank.is_none());
    assert!(args(&["--code-bank", "a", "--code-bank", "b"]).is_err());
    assert!(args(&["--code-bank"]).is_err());
}
