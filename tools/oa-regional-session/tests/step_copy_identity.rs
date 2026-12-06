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
// marks off, each is the value of the base before them (checked); the pixel digests did not change.
// The four frame digests and the two CLI digests were then re-recorded for the conflict probe: the safety
// stats in the frame text gained the probe_lines count; with that one field hidden each returns to the
// value above, and every pixel digest is unchanged.
//
// The rows for the default profile were re-recorded on 3 Dec for the 12,288-track default.
// Against the 32-track profile, two things moved and nothing else: the quarantine item id (the
// receipt cutoff limit is its stride, so 9 * 256 became 9 * 8192) and `provenance_sha256` of the
// synthetic MSAW service, which hashes the service limits. Conflict alerts, terrain alerts and
// their timing, tracks and pixel digests are identical. The `SMALL_*` rows keep the old values
// and pin them on `small_edge_profile`, the 32-track profile.
const DEFAULT_FRAMES: &str = "0b409a3fcf45ec6ed2e620b6dadc317dc456630500d9922c9544a2d295437a76";
const SMALL_DEFAULT_FRAMES: &str =
    "c50e49a37a3fb95a3d29c08c7131a5334f30b1f86c25c5cae9df702361924ae6";
const SMALL_MSAW_FRAMES: &str = "1dd4be2afffea77db309d80b513eba16e266c7675a2d0e48e55b69d6bddb4c9e";
const DEFAULT_PIXELS: &str = "1ac2463ddd4d0d6c66124a95cb4e56db4124298c3facd233ee3cd00552d0b27a";
const PEAK_FRAMES: &str = "c50e49a37a3fb95a3d29c08c7131a5334f30b1f86c25c5cae9df702361924ae6";
const PEAK_PIXELS: &str = "1ac2463ddd4d0d6c66124a95cb4e56db4124298c3facd233ee3cd00552d0b27a";
const HOUR_FRAMES: &str = "0b409a3fcf45ec6ed2e620b6dadc317dc456630500d9922c9544a2d295437a76";
const HOUR_PIXELS: &str = "1ac2463ddd4d0d6c66124a95cb4e56db4124298c3facd233ee3cd00552d0b27a";
const MSAW_FRAMES: &str = "a696af4a08bfbfad30f2ed5304103e12e203118fd829664814b49b5a60dc4d43";
const MSAW_PIXELS: &str = "e802470fa253fc147b2f27fd8a7d58f80ab61ee0f05bdaab4128ac43176876c6";
const CLI_SESSION_FRAME_LINES: &str =
    "bb0a0b6d56afb2a5f012deb670ee8602b629d443a3dd952eaaf3fec9fb5dc824";
const CLI_MSAW_FRAME_LINES: &str =
    "f03bb6adce58da9794d03f6a6ef17611d4152cb3ab36bab69a2035f181063fb0";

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

// REQ: OA-REG-018
#[test]
fn small_edge_profile_fixture_outputs_equal_the_copying_step() {
    let (model, sha) = model_and_sha();
    let runtime =
        regional_new_with_profile(model, sha, *b"ZAU1", config(), common::small_edge_profile())
            .expect("runtime");
    let (frames, pixels) = run_fixture(runtime, SESSION, false);
    assert_eq!(frames, SMALL_DEFAULT_FRAMES);
    assert_eq!(pixels, DEFAULT_PIXELS);

    let (model, sha) = model_and_sha();
    let runtime =
        regional_new_with_profile(model, sha, *b"ZAU1", config(), common::small_edge_profile())
            .expect("runtime");
    let (frames, pixels) = run_fixture(runtime, MSAW_SESSION, true);
    assert_eq!(frames, SMALL_MSAW_FRAMES);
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
