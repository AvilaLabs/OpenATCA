//! The 3 NM separation settings through the CLI session path: logged once as record 54, said on the
//! status strip, and replayed from the log (OA-CA-090, OA-CA-091).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, DisplayOptions, ModelSource, MsawSource,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::separation_mode::{parse_settings, SeparationSettings};
use std::path::PathBuf;

const SECOND: i64 = 1_000_000_000;
fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-separation-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(separation: Option<SeparationSettings>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: DisplayOptions::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation,
    }
}

fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for second in 1..=4_i64 {
        let t = second * SECOND;
        let lon = -869_990_000 + second * 12_000;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    text
}

fn run(dir: &std::path::Path, separation: Option<SeparationSettings>) -> Result<PathBuf, String> {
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
        options(separation),
        None,
    )?;
    Ok(log)
}

/// The pixel digest of each frame record of the run's evidence.
fn pixel_digests(log: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(evidence_path(log)).unwrap();
    text.lines()
        .filter_map(|line| {
            line.split('\t')
                .skip_while(|field| *field != "frame")
                .nth(3)
        })
        .map(str::to_owned)
        .collect()
}

// REQ: OA-CA-090, OA-CA-091
#[test]
fn the_separation_settings_are_logged_said_and_replayed_from_the_log() {
    let settings = parse_settings(
        b"OA-SEPARATION\t1\nbasis=track\nadsb_areas_validated=yes\nfeed_labels_non_direct=no\n",
    )
    .unwrap();
    let (with, without) = (temp("with"), temp("without"));
    let log = run(&with, Some(settings)).unwrap();
    let evidence = evidence_path(&log);
    let lines = std::fs::read_to_string(&evidence).unwrap();
    assert!(
        lines.contains("separation settings SEP TRACK +ADSB AREAS"),
        "{lines}"
    );
    // The development settings have no minimum that needs eligibility, so nothing is missing.
    assert!(
        !lines.contains("ELIGIBILITY BY RADAR NOT IN THIS LOG"),
        "{lines}"
    );
    let written = std::fs::read_to_string(with.join("out").join("settings.tsv")).unwrap();
    assert!(
        written.contains("separation\tSEP TRACK +ADSB AREAS\n"),
        "{written}"
    );
    // The replay is given no settings: the log has them, and the frames that say them match.
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(None),
        Some(&evidence),
    )
    .expect("replay matches the live evidence");
    assert!(report.contains("replay matches live evidence"), "{report}");
    // A log with no record replays with the default, and says nothing of it.
    let plain = run(&without, None).unwrap();
    let lines = std::fs::read_to_string(evidence_path(&plain)).unwrap();
    assert!(!lines.contains("separation settings"), "{lines}");
    replay_input_log(
        &plain,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(None),
        Some(&evidence_path(&plain)),
    )
    .expect("a log without the record replays as before");
    // The status is drawn: the same rows give different pixels.
    let (a, b) = (pixel_digests(&log), pixel_digests(&plain));
    assert!(!a.is_empty() && a.len() == b.len());
    assert_ne!(a, b);
    for dir in [with, without] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
