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
    flush_receipt_group, regional_new_with_profile, session_cursor_new, RegionalRunProfile,
};
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const SESSION: &str = include_str!("../examples/synthetic-session.tsv");
const MSAW_SESSION: &str = include_str!("../examples/synthetic-msaw.tsv");

// The default, small-edge, peak and hour frame digests and the CLI session frame-line digest were re-recorded (17 Dec 2026,
// row w5-18, OA-DIF-041 and OA-DIF-037): the session fixture loses the track feed and its flight feed has sent nothing
// for 5 s, so the mode text is now `MODE NO SURVEILLANCE | NO FLIGHT DATA | FUSION OFF - REPORT TO TECHNICIAN` in place of
// `MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | ...`, which claimed flight data that was gone. Cut proof: with the
// both-lost case taken out of `automation_status` every value before this change comes back (checked); no pixel
// digest moved and the MSAW fixtures never lose both feeds.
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
// All frame and CLI digests below were re-recorded (7 Dec 2026, OA-REG-102) for the 962 px default frame
// and the banner texts that now carry the next step. Checked by dumping the full frame text of every
// frame of every fixture on the base and on this change: the only differences are warning and notice
// text, and the display counts that depend on the wider scope (drawn, off_map, leader_lines, displayed,
// ownership_unknown_tracks, altitude_only_blocks, coasting, uncertain, symbol_only_targets); every track,
// alert, receipt, counter and the MSAW provenance hash is identical.
// The default, peak, hour and small-edge frame digests, the pixel digest and the CLI session digest were
// re-recorded (7 Dec 2026, OA-DSP-124) for the `REPORT TO TECHNICIAN` line drawn under `SURVEILLANCE
// LOST`: the session fixture loses surveillance, so the notice now has a second line. Checked by dumping
// the full frame text of every frame on the base and on this change: only the frame hashes differ; every
// track, alert, receipt, counter and warning is identical. The MSAW fixtures never show the notice and
// are unchanged.
// Every frame and pixel digest was re-recorded again (17 Dec 2026) for the status-strip safety row 8 -> 10 px for legibility (OA-DIF-030), frame 1200 x 604. Checked by dumping the full frame text of
// every frame of the synthetic session and the synthetic MSAW session on the base and on this change: the only field that differs
// is the picture's own hash (`frame_sha256`); every track, alert, receipt, counter and warning is identical.
// The frame digests, the pixel digests of the sessions that sound and the two CLI digests were re-recorded again (17 Dec 2026,
// OA-DSP-175) for the aural events the frame text prints and the sound marks the strip draws; every track, alert, receipt, counter
// and warning is identical, and the digests of a frame that sounds nothing are unchanged.
// The rows for the default profile were re-recorded on 3 Dec for the 12,288-track default.
// Against the 32-track profile, two things moved and nothing else: the quarantine item id (the
// receipt cutoff limit is its stride, so 9 * 256 became 9 * 8192) and `provenance_sha256` of the
// synthetic MSAW service, which hashes the service limits. Conflict alerts, terrain alerts and
// their timing, tracks and pixel digests are identical. The `SMALL_*` rows keep the old values
// and pin them on `small_edge_profile`, the 32-track profile.
// All frame and CLI digests were re-recorded again (7 Dec 2026, OA-FLT-072) for the aircraft type operation: the
// flight statistics in the frame text gained 13 slots (one operation of 13 refusal reasons) in
// `refused_by_operation_reason`. Checked by dumping the full frame text of every frame of every fixture on the
// base and on this change and comparing the tokens: the only difference is 13 added `0` values per frame in
// that one array (10 frames of each of the default, peak and hour fixtures, 14 of the small edge fixtures, 4 of
// the MSAW fixture); the pixel digests, and the image digest of every CLI frame line, are unchanged and only
// the evidence digest of each CLI frame line moves.
// All frame digests and the MSAW pixel digest were re-recorded again (8 Dec 2026, OA-DSP-149) for block
// placement. Checked by dumping the full frame text of every frame of every fixture on the base and on this
// change: after the frame hash is left out the text is identical, and the final raster of every fixture but the
// MSAW one is byte-identical; in the MSAW fixture 495 pixels differ, all of one block's text and its leader line.
// All frame digests and the CLI frame-line digests were re-recorded again (9 Dec 2026, row w2-62) for the new frame fields
// `ca_rate_unknown_causes` and `ca_rate_outcomes`: with those two arrays cut from the text, every recorded value before this
// change comes back; the pixel digests and the image digest of every CLI frame line are unchanged.
// Re-recorded (10 Dec 2026, OA-CA-076): the frame text prints `open_evicted: 0` (the eviction fix); without
// that line the old value a26bdb8a...92f4 comes back.
// Re-recorded (10 Dec 2026, row w3-03) for the font's `!`: a `CA!` tag drew the crossed box and now draws a bang, so the
// frame hash in the text moves. Cut proof: with the `!` glyph removed from `font.rs` every value of this file before this
// change comes back (checked); the pixel digests did not move.
// All frame digests and the two CLI frame-line digests were re-recorded again (row w5-03) for the two flight-statistics
// counters the frame text prints (`feed_owner_changes`, `altitude_forms_not_carried`); every pixel digest and the image
// digest of every CLI frame line are unchanged.
// Re-recorded (23 Dec 2026, OA-DSP-085, rows w4-21 and w2-54): a block in an alert keeps its rows, size and place in the off
// half of the flash, so the picture's hash in the frame text moves. Every frame digest moves (default and hour
// were 73192ba2...b77f, small default and peak b254875e...a23c, MSAW 1cc9f55b...def7, small MSAW 84cf4698...a28e), so do the two
// CLI frame-line digests (session was 8782fc84...5253, msaw 978acc5b...8d6f) and the MSAW pixel digest (was
// 3f36f597...dda7); the other pixel digests are unchanged. Cut proof: with the off half's blank tag row and alert mark
// removed every old value comes back exactly (checked).
const DEFAULT_FRAMES: &str = "6ba30fb0ded931444336594bd1831aafee11aabd8e7443d7d5dbae2302bd8eb2";
// Re-recorded (10 Dec 2026, OA-CA-076): the frame text prints `open_evicted: 0` (the eviction fix); without
// that line the old value c2896995...5e99 comes back.
const SMALL_DEFAULT_FRAMES: &str =
    "4e4ab3269aac13c430bc9683b878a8ba8f1b4ea4fae9be558f00c588f7852c0a";
// Re-recorded (10 Dec 2026, OA-CA-076): the frame text prints `open_evicted: 0` (the eviction fix); without
// that line the old value 8c431cc0...5730 comes back.
const SMALL_MSAW_FRAMES: &str = "cfa2bec74adb04a3823963f84322af2750b7736b4e4ddec9545edd8ac534d54d";
const DEFAULT_PIXELS: &str = "0263008735bb2398cedc3a326f0e7cad826099e0581c13567c21d16038366d76";
// Re-recorded (10 Dec 2026, OA-CA-076): the frame text prints `open_evicted: 0` (the eviction fix); without
// that line the old value c2896995...5e99 comes back.
const PEAK_FRAMES: &str = "4e4ab3269aac13c430bc9683b878a8ba8f1b4ea4fae9be558f00c588f7852c0a";
const PEAK_PIXELS: &str = "0263008735bb2398cedc3a326f0e7cad826099e0581c13567c21d16038366d76";
// Re-recorded (10 Dec 2026, OA-CA-076): the frame text prints `open_evicted: 0` (the eviction fix); without
// that line the old value a26bdb8a...92f4 comes back.
const HOUR_FRAMES: &str = "6ba30fb0ded931444336594bd1831aafee11aabd8e7443d7d5dbae2302bd8eb2";
const HOUR_PIXELS: &str = "0263008735bb2398cedc3a326f0e7cad826099e0581c13567c21d16038366d76";
// Re-recorded (10 Dec 2026, OA-CA-076): the frame text prints `open_evicted: 0` (the eviction fix); without
// that line the old value 680f6f4c...50ee comes back.
const MSAW_FRAMES: &str = "27982c15334fd962e59f8ee2aa0df65513ba84f4e4477f023fa0bed07f9d1f91";
const MSAW_PIXELS: &str = "7649a322f8ac5fc9ea05462e2e7ac8824f748944af5efe2b25f89a6265a81a00";
// Re-recorded (10 Dec 2026, OA-CA-076): the frame report the CLI writes prints `open_evicted: 0` in each
// frame's conflict-alert counters, and the digest takes the report. With that one line cut from the
// report the old values come back exactly (checked): 21bfe557...90bf (session) and c196f6f5...6e09 (msaw).
// Re-recorded (12 Dec 2026, OA-REG-002): the frame report prints the flight statistics, whose refusal
// table gained 13 slots for the liveness operation. With the last 13 values of that one array cut from each
// frame report, the old values come back exactly (checked): 4d8e4ce5c77441ab42bdb4c9b717d672641eadb1ecc2a8932a290a40ee7a9c78 (session) and
// 4c40886281a2edab67e86880f39aa9bb33de2c2505cb836265e6af4c4d21de9d (msaw).
// Re-recorded (15 Dec 2026, OA-FLT-083): the refusal table gained 13 more slots for the beacon operation. With the
// last 13 values of that one array cut from each frame report, the old values come back exactly (checked):
// e17f3fae39cfad601e0ec07d4728ffc1dfb837e6ca16580c3809b15cf0514215 (session) and
// c9bd8bf50af889611ba40a6187020afa52da6f19c65b8b07dfb4b74b17abe7cb (msaw). The five frame digests above are
// unchanged: their text is taken without the last 26 values of the array.
const CLI_SESSION_FRAME_LINES: &str =
    "64382de4dee97a357a3870d0360c4c385fd558f8d9676f806e48bacba09f39d6";
const CLI_MSAW_FRAME_LINES: &str =
    "5fd83ae6b21be4f4b631299b968decee2df47da4e7f5f7629ef92b4199190241";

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
    // The terrain inhibits in force are a new frame field (OA-CA-062); none is in force in these
    // runs, so the text is taken without it and the recorded digests stand.
    if let Some(i) = text.find("terrain_inhibits: [], ") {
        text.replace_range(i..i + "terrain_inhibits: [], ".len(), "");
    }
    // The count of pairs left out as untracked (OA-CA-078) is a new frame field, zero in these runs:
    // taken out likewise.
    if let Some(i) = text.find("untracked_pairs: 0, ") {
        text.replace_range(i..i + "untracked_pairs: 0, ".len(), "");
    }
    // The liveness operation (OA-REG-002) made the operation count 21, not 20, and the beacon
    // operation (OA-FLT-083) 22: the refusal table in the flight statistics gained its last 26
    // slots, one row of 13 reasons for each. They are left out, so the digests recorded below stand
    // (checked: with them out the new text hashes to the recorded values).
    let key = "refused_by_operation_reason: [";
    if let Some(i) = text.find(key) {
        let open = i + key.len();
        let close = open + text[open..].find(']').expect("the array closes");
        let mut items: Vec<&str> = text[open..close].split(", ").collect();
        items.truncate(items.len() - 26);
        let kept = items.join(", ");
        text.replace_range(open..close, &kept);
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
    // The fixture's frames are pinned with its entries taken and no chain kept.
    oa_regional_session::runtime::regional_allow_unaudited_entries_for_test(&mut runtime);
    if msaw {
        oa_regional_session::runtime::regional_enable_synthetic_msaw(&mut runtime)
            .expect("synthetic MSAW attaches");
    }
    let mut cursor = session_cursor_new();
    let mut frames = String::new();
    let mut count = 0usize;
    for line in text.lines().skip(1) {
        let mut texts = oa_regional_session::RouteTexts::new();
        let event = oa_regional_session::parse_event_line_into(line, &mut texts)
            .expect("fixture row parses");
        if let Some(batch) = oa_regional_session::push_event_with_text(&mut cursor, event, &texts)
            .expect("fixture order holds")
        {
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

/// The digests were recorded when `run` kept no entry chain, so a dispatch said it had no record.
/// A run with controller entries needs a chain now (OA-AUDIT-017): each record's sequence is taken
/// out into `recorded` and the text reads as it did, so the recorded digests stand.
fn unrecord_dispatches(report: &mut String, recorded: &mut Vec<u64>) {
    let key = "audit_sequence: Some(";
    while let Some(start) = report.find(key) {
        let value = start + key.len();
        let end = value + report[value..].find(')').expect("the end of the sequence");
        let sequence = report[value..end].trim().trim_end_matches(',');
        recorded.push(sequence.parse().expect("a sequence"));
        report.replace_range(start..=end, "audit_sequence: None");
    }
}

/// Runs the CLI on one fixture and returns the digest of the manifest's per-frame lines (frame
/// number, receipt, evidence digest and image digest). The executable and report digests differ
/// between builds and are not part of the comparison.
fn cli_frame_lines_digest(name: &str, input_text: &str, extra: &[&str], records: &[u64]) -> String {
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
        .arg("--entry-audit")
        .arg(output.with_extension("entry-audit"))
        .output_retrying()
        .expect("CLI");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest = fs::read_to_string(output.join("manifest.tsv")).expect("manifest");
    // The frame report prints the terrain inhibits in force, a new frame field (OA-CA-062) and
    // empty here. Each report is hashed again without its line, so the recorded digests stand.
    let mut recorded = Vec::new();
    let lines: String = manifest
        .lines()
        .filter(|line| line.starts_with("frame\t"))
        .map(|line| {
            let mut fields: Vec<String> = line.split('\t').map(str::to_owned).collect();
            let name = fields.get(3).expect("the report's name");
            let mut report = fs::read_to_string(output.join(name)).expect("frame report");
            let key = "terrain_inhibits: [],\n";
            let i = report.find(key).expect("the report prints the field");
            let indent = report[..i].len() - report[..i].trim_end_matches(' ').len();
            report.replace_range(i..i + key.len() + indent, "");
            // The count of pairs left out as untracked (OA-CA-078) is another new field, zero here.
            let key = "untracked_pairs: 0,\n";
            let i = report.find(key).expect("the report prints the field");
            let indent = report[..i].len() - report[..i].trim_end_matches(' ').len();
            report.replace_range(i..i + key.len() + indent, "");
            unrecord_dispatches(&mut report, &mut recorded);
            *fields.get_mut(4).expect("the report's digest") =
                oa_sha256::to_hex(&oa_sha256::sha256(report.as_bytes()));
            format!("{}\n", fields.join("\t"))
        })
        .collect();
    assert!(
        lines.lines().count() > 1,
        "the manifest lists several frames"
    );
    assert_eq!(
        recorded, records,
        "the records of the entries that took effect"
    );
    fs::remove_dir_all(root).expect("cleanup");
    oa_sha256::to_hex(&oa_sha256::sha256(lines.as_bytes()))
}

// REQ: OA-REG-018
#[test]
fn cli_session_frame_digests_equal_the_copying_step() {
    // Record 1 is the start of the run and 5 the refusal of SECTOR1's altitude after its handoff; a
    // refused entry prints none.
    assert_eq!(
        cli_frame_lines_digest("session", SESSION, &[], &[2, 3, 4, 6]),
        CLI_SESSION_FRAME_LINES
    );
}

// REQ: OA-REG-018
#[test]
fn cli_synthetic_msaw_frame_digests_equal_the_copying_step() {
    assert_eq!(
        cli_frame_lines_digest("msaw", MSAW_SESSION, &["--synthetic-msaw"], &[]),
        CLI_MSAW_FRAME_LINES
    );
}
