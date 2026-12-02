#![allow(clippy::expect_used)]
//! The step no longer copies the runtime (OA-REG-018). Every safety output of the committed
//! fixtures must stay byte-identical to what the copying step produced. The constants below were
//! recorded by running these same fixtures on origin/main at c0fb688, before the step copy was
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

// Recorded from origin/main c0fb688 (the step still copied the runtime).
const DEFAULT_FRAMES: &str = "4802d40ae9bad27ba575954e9891fa8c908658bd0dac6cd1ec1572e3f20f5d2a";
const DEFAULT_PIXELS: &str = "2fd0a02adcd2391466721dad0bf703d507f568658aca762809e7fd34f0f89072";
const PEAK_FRAMES: &str = "4802d40ae9bad27ba575954e9891fa8c908658bd0dac6cd1ec1572e3f20f5d2a";
const PEAK_PIXELS: &str = "2fd0a02adcd2391466721dad0bf703d507f568658aca762809e7fd34f0f89072";
const HOUR_FRAMES: &str = "6a9f180a00ce99ca6f0d6686fda90d129bf1da1c223944e5d3f167d39610e325";
const HOUR_PIXELS: &str = "2fd0a02adcd2391466721dad0bf703d507f568658aca762809e7fd34f0f89072";
const MSAW_FRAMES: &str = "43749cf01af008f71ad7230a7a8b0225372b461a05b277327d2aec10f709cd24";
const MSAW_PIXELS: &str = "3e4c98341c6388f857c6b82de5396a31aa8b0f3b5c07a760a2eee7bde6a110c0";
const CLI_SESSION_FRAME_LINES: &str =
    "1556c215f6a9ae553683f28845d2ef59fb5b22b92f966a6db11be9799c7ec7e0";
const CLI_MSAW_FRAME_LINES: &str =
    "5e0a5c233b77a6f1ce26ce5043a415922f01a2d901f241673ab9dd9db2cca744";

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
            frames.push_str(&format!("{frame:?}\n"));
            count += 1;
        }
    }
    if let Some(batch) = flush_receipt_group(&mut cursor).expect("final group closes") {
        let frame = regional_step_optional(&mut runtime, &batch).expect("final cutoff runs");
        frames.push_str(&format!("{frame:?}\n"));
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
