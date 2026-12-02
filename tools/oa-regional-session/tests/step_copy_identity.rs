#![allow(clippy::expect_used)]
//! The step no longer copies the runtime (OA-REG-018). Every safety output of the committed
//! fixtures must stay byte-identical to what the copying step produced. The constants below were
//! recorded by running these same fixtures on origin/main at c929299, before the step copy was
//! removed: frame digests (tracks, conflict alert, MSAW, receipts, quarantine and controller
//! evidence, as one `Debug` text per frame), the digest of the final raster, and the per-frame
//! evidence and image digests that the CLI writes to its manifest.

mod common;
use common::RunCopiedBinary;

use oa_regional_session::runtime::{regional_new, regional_pixels, regional_step_optional};
use oa_regional_session::{
    flush_receipt_group, parse_event_line, push_event, regional_new_with_profile,
    session_cursor_new, RegionalRunProfile,
};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const SESSION: &str = include_str!("../examples/synthetic-session.tsv");
const MSAW_SESSION: &str = include_str!("../examples/synthetic-msaw.tsv");

// Recorded from origin/main c929299 (the step still copied the runtime), the frame digests with
// the conflict-alert grid work counter's value left out (see `frame_text`). The two CLI digests
// were re-recorded when the scan stopped paying for cells with no aircraft: the evidence digest
// on each manifest line hashes that counter; the image digests on the same lines are unchanged
// (the pixel digests above). The frame digests were re-recorded on origin/train/stack-17 with the
// value masked, and are equal on the scan before and after (checked with both scans); the
// controller-entry changes of that base (OA-UI-021, OA-UI-025, OA-UI-026) are in them. The two
// MSAW digests (frames and CLI frame lines) were re-recorded when the frame text gained the CIFP
// identity (none in these sessions) on top of the rebased main; the pixel digests did not change.
const DEFAULT_FRAMES: &str = "640da98a666567bc05586b5acfd896e5daab3953fcde379aca6869b5e04e6859";
const DEFAULT_PIXELS: &str = "c2efb5b71e34c4ae5403761b2d758325e876df62fb78dab24448d25792bc17e0";
const PEAK_FRAMES: &str = "640da98a666567bc05586b5acfd896e5daab3953fcde379aca6869b5e04e6859";
const PEAK_PIXELS: &str = "c2efb5b71e34c4ae5403761b2d758325e876df62fb78dab24448d25792bc17e0";
const HOUR_FRAMES: &str = "1d81a81ca5efab9fb7ad38c1fdba0396d241faf398c1da7918f288861462c0af";
const HOUR_PIXELS: &str = "c2efb5b71e34c4ae5403761b2d758325e876df62fb78dab24448d25792bc17e0";
const MSAW_FRAMES: &str = "a11b0fed7960923a9cd9e87b1219d77836fe328729561c148b8d6097ad18254b";
const MSAW_PIXELS: &str = "daea84cdbe0931adaa96a128db3cbcb571087572a22cb7673ef9ce3fedcbba03";
const CLI_SESSION_FRAME_LINES: &str =
    "33a528dfc20be7188a1930e58f8616daeb837a59659beb0ddf537b165edadea8";
const CLI_MSAW_FRAME_LINES: &str =
    "a38ee1cedf745d8543409c869f508d1f802401cb423159b836913dd515f3309e";

static CLI_PROCESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn model_and_sha() -> (oa_airspace::core::model::Model, [u8; 32]) {
    let model = oa_regional_session::cli::synthetic_model().expect("public synthetic model");
    let encoded = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    (model, oa_sha256::sha256(&encoded))
}

fn config() -> oa_regional_session::surveillance::SurveillanceConfig {
    oa_regional_session::surveillance::SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    }
}

/// The frame's debug text with the value of the conflict-alert grid work counter left out: the
/// one count the scan changed (it no longer pays for cells with no aircraft), so every other
/// field of the digests recorded below is the one the copying step produced.
fn frame_text(frame: &impl std::fmt::Debug) -> String {
    let mut text = format!("{frame:?}\n");
    while let Some(i) = text.find("grid_work: ") {
        let from = i + "grid_work: ".len();
        let to = from
            + text[from..]
                .find(|c: char| !c.is_ascii_digit())
                .expect("a digit ends");
        text.replace_range(i..to, "gw: X");
    }
    text
}

/// Runs every receipt cutoff of the fixture (a source-only cutoff digests as `None`) and returns (digest of every frame, digest of the
/// final raster).
fn run_fixture(
    mut runtime: oa_regional_session::runtime::RegionalRuntime,
    text: &str,
    msaw: bool,
) -> (String, String) {
    if msaw {
        oa_regional_session::runtime::regional_enable_synthetic_msaw(&mut runtime)
            .expect("synthetic MSAW attaches");
    }
    let mut cursor = session_cursor_new();
    let mut frames = String::new();
    let mut count = 0usize;
    for line in text.lines().skip(1) {
        let event = parse_event_line(line).expect("fixture row parses");
        if let Some(batch) = push_event(&mut cursor, event).expect("fixture order holds") {
            let frame = regional_step_optional(&mut runtime, &batch).expect("fixture cutoff runs");
            frames.push_str(&frame_text(&frame));
            count += 1;
        }
    }
    if let Some(batch) = flush_receipt_group(&mut cursor).expect("final group closes") {
        let frame = regional_step_optional(&mut runtime, &batch).expect("final cutoff runs");
        frames.push_str(&frame_text(&frame));
        count += 1;
    }
    assert!(count > 1, "the fixture publishes several frames");
    let pixels = regional_pixels(&runtime).expect("raster is published");
    (
        oa_sha256::to_hex(&oa_sha256::sha256(frames.as_bytes())),
        oa_sha256::to_hex(&oa_sha256::sha256(pixels)),
    )
}

// REQ: OA-REG-018
#[test]
fn default_profile_fixture_outputs_equal_the_copying_step() {
    let (model, sha) = model_and_sha();
    let runtime = regional_new(model, sha, *b"ZAU1", config()).expect("runtime");
    let (frames, pixels) = run_fixture(runtime, SESSION, false);
    assert_eq!(frames, DEFAULT_FRAMES);
    assert_eq!(pixels, DEFAULT_PIXELS);
}

// REQ: OA-REG-018
#[test]
fn recorded_peak_profile_fixture_outputs_equal_the_copying_step() {
    let (model, sha) = model_and_sha();
    let runtime = regional_new_with_profile(
        model,
        sha,
        *b"ZAU1",
        config(),
        RegionalRunProfile::recorded_peak_rendered(),
    )
    .expect("runtime");
    let (frames, pixels) = run_fixture(runtime, SESSION, false);
    assert_eq!(frames, PEAK_FRAMES);
    assert_eq!(pixels, PEAK_PIXELS);
}

// REQ: OA-REG-018
#[test]
fn recorded_hour_profile_fixture_outputs_equal_the_copying_step() {
    let (model, sha) = model_and_sha();
    let runtime = regional_new_with_profile(
        model,
        sha,
        *b"ZAU1",
        config(),
        RegionalRunProfile::recorded_hour_rendered(),
    )
    .expect("runtime");
    let (frames, pixels) = run_fixture(runtime, SESSION, false);
    assert_eq!(frames, HOUR_FRAMES);
    assert_eq!(pixels, HOUR_PIXELS);
}

// REQ: OA-REG-018
#[test]
fn synthetic_msaw_fixture_outputs_equal_the_copying_step() {
    let (model, sha) = model_and_sha();
    let runtime = regional_new(model, sha, *b"ZAU1", config()).expect("runtime");
    let (frames, pixels) = run_fixture(runtime, MSAW_SESSION, true);
    assert_eq!(frames, MSAW_FRAMES);
    assert_eq!(pixels, MSAW_PIXELS);
}

/// Runs the CLI on one fixture and returns the digest of the manifest's per-frame lines (frame
/// number, receipt, evidence digest and image digest). The executable and report digests differ
/// between builds and are not part of the comparison.
fn cli_frame_lines_digest(name: &str, input_text: &str, extra: &[&str]) -> String {
    let _serial = CLI_PROCESS_LOCK.lock().expect("CLI fixture process lock");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "oa-step-identity-{name}-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("isolated directory");
    let input = root.join("input.tsv");
    fs::write(&input, input_text).expect("fixture input");
    let executable = root.join("oa-regional-session");
    fs::copy(env!("CARGO_BIN_EXE_oa-regional-session"), &executable)
        .expect("install standalone test binary");
    let output = root.join("out");
    let result = Command::new(&executable)
        .args(["run", "--synthetic-model"])
        .args(extra)
        .arg("--input")
        .arg(&input)
        .arg("--out")
        .arg(&output)
        .output_retrying()
        .expect("CLI");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest = fs::read_to_string(output.join("manifest.tsv")).expect("manifest");
    let lines: String = manifest
        .lines()
        .filter(|line| line.starts_with("frame\t"))
        .map(|line| format!("{line}\n"))
        .collect();
    assert!(
        lines.lines().count() > 1,
        "the manifest lists several frames"
    );
    fs::remove_dir_all(root).expect("cleanup");
    oa_sha256::to_hex(&oa_sha256::sha256(lines.as_bytes()))
}

// REQ: OA-REG-018
#[test]
fn cli_session_frame_digests_equal_the_copying_step() {
    assert_eq!(
        cli_frame_lines_digest("session", SESSION, &[]),
        CLI_SESSION_FRAME_LINES
    );
}

// REQ: OA-REG-018
#[test]
fn cli_synthetic_msaw_frame_digests_equal_the_copying_step() {
    assert_eq!(
        cli_frame_lines_digest("msaw", MSAW_SESSION, &["--synthetic-msaw"]),
        CLI_MSAW_FRAME_LINES
    );
}
