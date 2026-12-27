#![allow(clippy::expect_used)]
//! The output of the committed synthetic sessions (`examples/synthetic-session.tsv` and, with the
//! terrain warning on, `examples/synthetic-msaw.tsv`) on the default profile, pinned: the digest of
//! every frame's text and of the final raster.

use oa_regional_session::runtime::{
    regional_enable_synthetic_msaw, regional_new, regional_pixels, regional_step_optional,
};
use oa_regional_session::{flush_receipt_group, session_cursor_new};

const SESSION: &str = include_str!("../examples/synthetic-session.tsv");
const MSAW_SESSION: &str = include_str!("../examples/synthetic-msaw.tsv");
// Re-recorded (OA-DSP-116): this session, at ZAU1, now draws its own flights' full block, as a session at
// every center does; only the frame text moves. Cut proof: with the old block rule back the old value returns.
const FRAMES: &str = "84f6043506015de8654348e17c908a595be89fe85312a9ef0c25ec94f2b58574";
const PIXELS: &str = "0263008735bb2398cedc3a326f0e7cad826099e0581c13567c21d16038366d76";
const MSAW_FRAMES: &str = "27982c15334fd962e59f8ee2aa0df65513ba84f4e4477f023fa0bed07f9d1f91";
const MSAW_PIXELS: &str = "7649a322f8ac5fc9ea05462e2e7ac8824f748944af5efe2b25f89a6265a81a00";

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

/// The frame's debug text without the conflict-alert work counter's value, the first-report counters,
/// the empty terrain inhibits, the untracked-pair count and the last 26 refusal counts: the digest
/// was taken without them.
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
    if let Some(i) = text.find("first_reports: FirstReportStats") {
        let to = i + text[i..]
            .find("ground_transitions_applied: ")
            .expect("the next field follows");
        text.replace_range(i..to, "");
    }
    if let Some(i) = text.find("terrain_inhibits: [], ") {
        text.replace_range(i..i + "terrain_inhibits: [], ".len(), "");
    }
    if let Some(i) = text.find("untracked_pairs: 0, ") {
        text.replace_range(i..i + "untracked_pairs: 0, ".len(), "");
    }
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
    session: &str,
) -> (String, String) {
    // The fixture's frames are pinned with its entries taken and no chain kept.
    oa_regional_session::runtime::regional_allow_unaudited_entries_for_test(&mut runtime);
    let mut cursor = session_cursor_new();
    let mut frames = String::new();
    let mut count = 0usize;
    for line in session.lines().skip(1) {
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

#[test]
fn the_synthetic_session_output_is_pinned() {
    let (model, sha) = model_and_sha();
    let runtime = regional_new(model, sha, *b"ZAU1", config()).expect("runtime");
    let (frames, pixels) = run_fixture(runtime, SESSION);
    assert_eq!(frames, FRAMES);
    assert_eq!(pixels, PIXELS);
}

#[test]
fn the_synthetic_terrain_warning_session_output_is_pinned() {
    let (model, sha) = model_and_sha();
    let mut runtime = regional_new(model, sha, *b"ZAU1", config()).expect("runtime");
    regional_enable_synthetic_msaw(&mut runtime).expect("synthetic terrain warning attaches");
    let (frames, pixels) = run_fixture(runtime, MSAW_SESSION);
    assert_eq!(frames, MSAW_FRAMES);
    assert_eq!(pixels, MSAW_PIXELS);
}
