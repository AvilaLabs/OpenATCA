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
// identity (none in these sessions) on top of the new scope glyphs; the pixel digests did not change.
// The default, peak, hour and CLI frame digests were re-recorded when a refused input began to
// draw its REFUSED line on the status strip (the fixture session refuses items, and the frame
// text prints that line among its warnings); the pixel digests did not change.
// The frame and CLI digests below are the combined pin of the altitude count, tags, duplicate-code count and
// first-report counters: with those fields cut from the text, the first-report symbols off and the session
// marks off, each is the value of the base before them (checked). The coast list and the status area
// (OA-DSP-108, OA-DSP-109) are drawn on every frame since: with them off every digest below is the
// value recorded before them (checked), so the new values are those texts and nothing else.
const DEFAULT_FRAMES: &str = "7602a84b372f4f929536fe24a21d431c29de864d327081f0c7883e632a94cb5c";
const DEFAULT_PIXELS: &str = "90bf8b5d6d17d280b31a76aed61f086f89ed087696ce404b8638a8a83b1e8eb5";
const PEAK_FRAMES: &str = "7602a84b372f4f929536fe24a21d431c29de864d327081f0c7883e632a94cb5c";
const PEAK_PIXELS: &str = "90bf8b5d6d17d280b31a76aed61f086f89ed087696ce404b8638a8a83b1e8eb5";
const HOUR_FRAMES: &str = "9433c14446f962a538ae8cc814bc2ca8c111aa7b188a28d4a1946e1e62c6aafa";
const HOUR_PIXELS: &str = "90bf8b5d6d17d280b31a76aed61f086f89ed087696ce404b8638a8a83b1e8eb5";
const MSAW_FRAMES: &str = "3da4a16ca02d271983826ed2d4ac3604bfbae698ad9f47fae50f2cbe655e5d01";
const MSAW_PIXELS: &str = "9e287f1b8991f417c7bcf0dd8b202728eb055381510248256736baf7880bb101";
const CLI_SESSION_FRAME_LINES: &str =
    "542ff2e648f5789db211e886f7294d11a66e9c167fb99f8ca2f8635419b08d90";
const CLI_MSAW_FRAME_LINES: &str =
    "f7c22ccc385575a911ff9c4a5cc8add654bb7c529f9e960f2a510f50a8739be3";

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
    // The first-report counters are a new frame field, not a change of any recorded output.
    if let Some(i) = text.find("first_reports: FirstReportStats") {
        let to = i + text[i..]
            .find("ground_transitions_applied: ")
            .expect("the next field follows");
        text.replace_range(i..to, "");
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
