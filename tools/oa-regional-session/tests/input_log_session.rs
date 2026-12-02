//! The input log written through the CLI session path to a file, replayed from disk: identical
//! evidence, and a check that names the first differing frame.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, RecordedHourWindow,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use std::path::PathBuf;

const SECOND: i64 = 1_000_000_000;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-input-log-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(profile: RegionalCliProfile) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile,
        recorded_hour: None,
        review_view: None,
    }
}

fn run_logged(bytes: &[u8], dir: &std::path::Path, profile: RegionalCliProfile) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes,
            radar: None,
            input_log: Some(&log),
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(profile),
        None,
    )
    .expect("logged session runs");
    log
}

fn synthetic_rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for second in 1..=6_i64 {
        let t = second * SECOND;
        let lon = -869_990_000 + second * 12_000;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    // A row that does not parse is set aside, and the set-aside is logged too.
    text.push_str("v1\t7000000000\t7000000000\t99\tNOPE\tx\tx\tx\tx\n");
    text
}

// REQ: OA-REG-006
#[test]
fn a_cli_session_log_replays_from_the_file_with_identical_evidence() {
    let dir = temp("synthetic");
    let log = run_logged(
        synthetic_rows().as_bytes(),
        &dir,
        RegionalCliProfile::Default,
    );
    let evidence = evidence_path(&log);
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(RegionalCliProfile::Default),
        Some(&evidence),
    )
    .expect("replay from disk matches the live evidence");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let lines = std::fs::read_to_string(&evidence).unwrap();
    assert!(lines.lines().any(|line| line.contains("\tframe\t")));
    assert!(lines.lines().any(|line| line.contains("row set aside")));

    // Alter one frame digest in the live evidence: the check names that record and frame.
    let altered = lines.replacen("\tframe\t3\t", "\tframe\t3\t00", 1);
    std::fs::write(dir.join("altered.evidence"), altered).unwrap();
    let error = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(RegionalCliProfile::Default),
        Some(&dir.join("altered.evidence")),
    )
    .unwrap_err();
    assert!(error.contains("(frame 3) differs"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-006
#[test]
fn the_committed_real_excerpt_through_the_cli_replays_from_its_file() {
    use oa_regional_session::recordings_cli::convert_recorded_hour_window_scoped;
    use oa_regional_session::recordings_reader::{RecordingInput, RecordingSource};
    const FROM_NS: i64 = 1_794_690_000 * SECOND;
    let dir = temp("excerpt");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    let sfdps = dir.join("status.oaf");
    let mut status = vec![0; oa_feed::HEADER_LEN + oa_feed::TRAILER_LEN + 16];
    let len = oa_feed::encode_frame(
        &mut status,
        oa_feed::Kind::Status as u8,
        0,
        0,
        FROM_NS,
        FROM_NS / 1_000_000,
        b"synthetic status",
    )
    .unwrap();
    status.truncate(len);
    std::fs::write(&sfdps, status).unwrap();
    let converted = convert_recorded_hour_window_scoped(
        &[
            RecordingInput {
                source: RecordingSource::Adsb,
                path,
            },
            RecordingInput {
                source: RecordingSource::Sfdps,
                path: sfdps,
            },
        ],
        *b"ZAU1",
        (FROM_NS, FROM_NS + 20 * SECOND),
        None,
    )
    .expect("the committed excerpt converts");
    let profile = RegionalCliProfile::RecordedHourRendered;
    let window = RecordedHourWindow::new(FROM_NS, FROM_NS + 20 * SECOND).unwrap();
    let hour = RegionalSessionOptions {
        profile,
        recorded_hour: Some(window),
        review_view: None,
    };
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: converted.normalized_tsv.as_bytes(),
            radar: None,
            input_log: Some(&log),
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        hour,
        None,
    )
    .expect("the excerpt runs through the CLI with its log");
    let evidence = evidence_path(&log);
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        hour,
        Some(&evidence),
    )
    .expect("the excerpt replays identically from its file");
    let frames = std::fs::read_to_string(&evidence)
        .unwrap()
        .lines()
        .filter(|line| line.contains("\tframe\t"))
        .count();
    assert!(frames >= 15, "{frames} frames; {report}");
    let _ = std::fs::remove_dir_all(&dir);
}
