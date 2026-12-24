//! The beacon code bank through the CLI path to a file (OA-FLT-065): off, a run is the run it was;
//! on, the digest of the file is the log's first record and shows in the run settings, and a
//! replay with another file or none is refused by name.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile,
    RegionalSessionOptions, SessionInput,
};
use oa_regional_session::code_bank_session::{parse_bank_file, CodeBankConfig};
use oa_regional_session::input_log_file::evidence_path;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const BANK: &[u8] = b"RANGE 4001 4002\n";

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-code-bank-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(code_bank: Option<CodeBankConfig>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank,
        sua: None,
        wake: None,
        separation: None,
    }
}

/// Three flights go live in turn against a bank of two codes, with one aircraft in the air.
fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for second in 1..=3_i64 {
        let t = second * SECOND;
        let flight = u128::try_from(second).unwrap();
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t413000000\t-859958000\t10000\t0\t0\t0\tCALLSIGN\tABC101\n",
            second * 10, 1
        ));
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tFLIGHT\t{flight:032X}\t{:06X}\tZAU1\tFLIGHT\tPLAN\tPLAN{flight:08}\t2\n",
            second * 10 + 1,
            0xabc100 + flight
        ));
    }
    text
}

fn run(dir: &Path, code_bank: Option<CodeBankConfig>) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: rows().as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(code_bank),
        None,
    )
    .expect("logged session runs");
    log
}

fn evidence(log: &Path) -> Vec<String> {
    String::from_utf8(oa_sealed::read(evidence_path(log)).unwrap())
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn replay(log: &Path, code_bank: Option<CodeBankConfig>) -> Result<String, String> {
    replay_input_log(
        log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(code_bank),
        Some(&evidence_path(log)),
    )
}

// With the bank, the run's records are the records of the run without it plus the digest first; the
// settings name the digest, and without it they have no such line.
// REQ: OA-FLT-065
#[test]
fn a_run_with_the_bank_is_the_run_without_it_plus_its_digest_record() {
    let (on_dir, off_dir) = (temp("on"), temp("off"));
    let bank = parse_bank_file(BANK).unwrap();
    let (on, off) = (run(&on_dir, Some(bank)), run(&off_dir, None));
    let (live_on, live_off) = (evidence(&on), evidence(&off));
    assert!(live_on[0].contains(&format!("code bank {}", oa_sha256::to_hex(&bank.sha256()))));
    assert_eq!(live_on.len(), live_off.len() + 1);
    let body = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .map(|l| {
                l.split_once('\t')
                    .map(|(_, r)| r.to_owned())
                    .unwrap_or_default()
            })
            .collect()
    };
    // From the cutoff that leaves a flight without a code (the third flight, the bank holding
    // two) the strip carries `NO CODE 1 FLIGHT` and the state digest takes in the driver's
    // counters, so the frame, pixel and state digests differ; the sequence, alert and entry
    // digests never move, and before that cutoff every record is the same.
    let masked = |lines: &[String]| -> Vec<String> {
        body(lines)
            .into_iter()
            .map(|line| {
                let mut fields: Vec<&str> = line.split('\t').collect();
                if fields.first() == Some(&"frame") {
                    fields[2] = "frame";
                    fields[3] = "pixels";
                    fields[4] = "state";
                }
                fields.join("\t")
            })
            .collect()
    };
    assert_eq!(masked(&live_on)[1..], masked(&live_off)[..]);
    let (with, without) = (body(&live_on), body(&live_off));
    // The rules of the entry records and of the traffic, then three cutoffs that are the same.
    assert_eq!(with[1..6], without[..5]);
    assert_ne!(with[6], without[5]);
    let settings =
        String::from_utf8(oa_sealed::read(on_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(settings.contains(&format!(
        "code_bank_sha256\t{}\n",
        oa_sha256::to_hex(&bank.sha256())
    )));
    let off_settings =
        String::from_utf8(oa_sealed::read(off_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(!off_settings.contains("code_bank"));
    let _ = std::fs::remove_dir_all(&on_dir);
    let _ = std::fs::remove_dir_all(&off_dir);
}

// The replay with the same file matches the live evidence. Another file and none are refused by name.
// REQ: OA-FLT-065, OA-REG-078
#[test]
fn a_replay_with_the_same_bank_matches_and_another_or_none_is_refused_by_name() {
    let dir = temp("replay");
    let bank = parse_bank_file(BANK).unwrap();
    let log = run(&dir, Some(bank));
    let report = replay(&log, Some(bank)).expect("the same file replays");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let other = parse_bank_file(b"RANGE 4001 4003\n").unwrap();
    let error = replay(&log, Some(other)).unwrap_err();
    assert!(
        error.contains(&oa_sha256::to_hex(&bank.sha256()))
            && error.contains(&oa_sha256::to_hex(&other.sha256())),
        "{error}"
    );
    let error = replay(&log, None).unwrap_err();
    assert!(
        error.contains("was given none") && error.contains(&oa_sha256::to_hex(&bank.sha256())),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
