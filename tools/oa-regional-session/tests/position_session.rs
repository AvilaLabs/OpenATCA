//! The position profile through the CLI session path: logged as record 25, replayed from the log,
//! and refused at the startup check on a frame that cannot hold its rows (OA-DSP-127).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, DisplayOptions, ModelSource, MsawSource,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_scope_replay::position::PositionSettings;
use std::path::PathBuf;

const SECOND: i64 = 1_000_000_000;
const POSITION: PositionSettings = PositionSettings {
    pitch_um: 250,
    distance_mm: 600,
    brightness_pct: None,
};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-position-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(display: DisplayOptions) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display,
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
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

fn run(dir: &std::path::Path, display: DisplayOptions) -> Result<PathBuf, String> {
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
        options(display),
        None,
    )?;
    Ok(log)
}

const BIG: Option<(u32, u32)> = Some((2048, 1080));

// REQ: OA-DSP-127
#[test]
fn a_position_profile_is_logged_as_a_record_and_replays_from_the_log_alone() {
    let dir = temp("replay");
    let display = DisplayOptions {
        frame_size: BIG,
        position: Some(POSITION),
    };
    let log = run(&dir, display).expect("the profile runs on a frame that holds its rows");
    let evidence = evidence_path(&log);
    let lines = std::fs::read_to_string(&evidence).unwrap();
    assert!(
        lines.contains("position profile 250 um 600 mm"),
        "the record's evidence: {lines}"
    );
    // The replay is given the frame size and not the profile: the log has it.
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(DisplayOptions {
            frame_size: BIG,
            position: None,
        }),
        Some(&evidence),
    )
    .expect("replay matches the live evidence");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-DSP-127
#[test]
fn a_profile_changes_the_pixels_and_no_profile_is_todays_frames() {
    let (a, b, c) = (temp("none"), temp("with"), temp("none2"));
    let frames = |dir: &std::path::Path, display| {
        let log = run(dir, display).unwrap();
        let text = std::fs::read_to_string(evidence_path(&log)).unwrap();
        text.lines()
            .filter(|line| line.contains("\tframe\t"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let none = DisplayOptions {
        frame_size: BIG,
        position: None,
    };
    let plain = frames(&a, none);
    let sized = frames(
        &b,
        DisplayOptions {
            frame_size: BIG,
            position: Some(POSITION),
        },
    );
    assert!(!plain.is_empty() && plain.len() == sized.len());
    assert_ne!(plain, sized);
    assert_eq!(plain, frames(&c, none));
    for dir in [a, b, c] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// The session's own 1200 x 604 frame is under the strip's width at the profile's sizes: a profile there is
// refused at startup with the row, and without a profile the run is as before.
// REQ: OA-DSP-127
#[test]
fn a_profile_on_the_default_frame_is_refused_by_name_and_no_profile_still_runs() {
    let dir = temp("refused");
    let error = run(
        &dir,
        DisplayOptions {
            frame_size: None,
            position: Some(POSITION),
        },
    )
    .unwrap_err();
    assert!(
        error.contains(
            "the regional status strip needs 2033 x 411 px and the frame is 1200 x 604 px"
        ),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let dir = temp("default");
    assert!(run(&dir, DisplayOptions::default()).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
