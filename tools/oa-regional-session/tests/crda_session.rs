//! The converging-runway ghost config through the CLI path to a file (OA-DSP-130): off, a run is
//! the run it was; on, the digest of the file is the log's first record, shows in the run settings,
//! and a replay with another file or none is refused by name. The ghosts themselves, their
//! positions and their reasons are in the unit tests of `crda_session`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile,
    RegionalSessionOptions, SessionInput,
};
use oa_regional_session::crda_session::{parse_config, CrdaConfig};
use oa_regional_session::input_log_file::evidence_path;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
/// A crossing pair around 41.3 N 86.0 W, where the aircraft of `rows` flies: it is inside the
/// first approach's region, 300 m back from its reference point.
const FILE: &str = "pair\nmode tie\napproach A lat_e7=413000000 lon_e7=-860000000 course_mdeg=270000 length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\napproach B lat_e7=413050000 lon_e7=-860000000 course_mdeg=330000 length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\n";

fn config(text: &str) -> CrdaConfig {
    parse_config(text.as_bytes()).unwrap()
}

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-crda-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(crda: Option<CrdaConfig>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    }
}

/// One aircraft at 41.3 N 85.9958 W for six cutoffs: about 350 m east of the first approach's
/// reference point, on its centre line.
fn rows() -> String {
    rows_with(6, "")
}

/// [`rows`] for `count` cutoffs, each report followed by `tail` (an accuracy group that the
/// tracker takes as a good position makes the ghost possible).
fn rows_with(count: i64, tail: &str) -> String {
    let mut text = String::from("OA-RS\t1\n");
    for (n, second) in (1..=count).enumerate() {
        let t = second * SECOND;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t413000000\t-859958000\t10000\t0\t0\t0\tCALLSIGN\tABC101{tail}\n",
            n + 1,
            1
        ));
    }
    text
}

fn run(dir: &Path, crda: Option<CrdaConfig>) -> PathBuf {
    run_rows(dir, crda, &rows())
}

fn run_rows(dir: &Path, crda: Option<CrdaConfig>, text: &str) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: text.as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(crda),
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

fn replay(log: &Path, crda: Option<CrdaConfig>) -> Result<String, String> {
    replay_input_log(
        log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(crda),
        Some(&evidence_path(log)),
    )
}

// With the config, the run's frames are the frames of the run without it, record for record: a
// ghost is no aircraft, no alert and no row of any list. The log's first record is the digest and
// the run's settings name it.
// REQ: OA-DSP-130, OA-FLT-064
#[test]
fn a_run_with_the_config_has_the_frames_of_a_run_without_it_and_logs_the_digest_first() {
    let (on_dir, off_dir) = (temp("on"), temp("off"));
    let c = config(FILE);
    let on = run(&on_dir, Some(c));
    let off = run(&off_dir, None);
    let (live_on, live_off) = (evidence(&on), evidence(&off));
    assert!(live_on[0].contains(&format!("crda config {}", oa_sha256::to_hex(&c.sha256()))));
    assert_eq!(live_on.len(), live_off.len() + 1);
    // Each line starts with its record's number; what follows is the evidence.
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
    // This aircraft's reports do not give a good position, so there is no ghost, but the row
    // says why from the second cutoff: the frame digests differ there and nothing else does.
    let (on_body, off_body) = (body(&live_on), body(&live_off));
    assert_eq!(on_body.len() - 1, off_body.len());
    for (on_line, off_line) in on_body[1..].iter().zip(&off_body) {
        let cut = |line: &str| -> Vec<String> {
            line.split('\t')
                .enumerate()
                .filter(|(i, _)| !(line.starts_with("frame") && (2..=4).contains(i)))
                .map(|(_, f)| f.to_owned())
                .collect()
        };
        assert_eq!(cut(on_line), cut(off_line));
    }
    assert!(live_on.iter().filter(|l| l.contains("\tframe\t")).count() >= 6);
    let settings =
        String::from_utf8(oa_sealed::read(on_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(settings.contains(&format!(
        "crda_config_sha256\t{}\n",
        oa_sha256::to_hex(&c.sha256())
    )));
    assert!(settings.contains("crda_pairs\t1\n"));
    let off_settings =
        String::from_utf8(oa_sealed::read(off_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(!off_settings.contains("crda"));
    let _ = std::fs::remove_dir_all(&on_dir);
    let _ = std::fs::remove_dir_all(&off_dir);
}

// The replay with the same file matches the live evidence, frame for frame. A replay given another
// file, or none, is refused by name, at the first record.
// REQ: OA-FLT-064, OA-REG-078
#[test]
fn a_replay_with_the_same_file_matches_and_another_file_or_none_is_refused_by_name() {
    let dir = temp("replay");
    let c = config(FILE);
    let log = run(&dir, Some(c));
    let report = replay(&log, Some(c)).expect("the same file replays");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let other = config(&FILE.replace(
        "length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\napproach B",
        "length_m=5001 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\napproach B",
    ));
    let error = replay(&log, Some(other)).unwrap_err();
    assert!(
        error.contains(&format!(
            "crda config {} is not the one the log was written under, {}; start with the config the log was written under",
            oa_sha256::to_hex(&other.sha256()),
            oa_sha256::to_hex(&c.sha256())
        )),
        "{error}"
    );
    let error = replay(&log, None).unwrap_err();
    assert!(
        error.contains(&format!(
            "the log was written under crda config {} and this session was given none",
            oa_sha256::to_hex(&c.sha256())
        )),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The frame report of cutoff `n` with the frame digest's bytes left out: they are the only
/// bytes of it a ghost may change.
fn report(dir: &Path, n: usize) -> String {
    let text = String::from_utf8(
        oa_sealed::read(dir.join("out").join(format!("frame-{n:04}.txt"))).unwrap(),
    )
    .unwrap();
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim_start().starts_with("frame_sha256: [") {
            inside = true;
            out.push_str("frame_sha256 omitted\n");
        } else if inside {
            inside = !line.trim_start().starts_with("],");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// A rendered frame as (width, height, pixel bytes).
fn pixels(dir: &Path, n: usize) -> (usize, usize, Vec<u8>) {
    let bytes = oa_sealed::read(dir.join("out").join(format!("frame-{n:04}.ppm"))).unwrap();
    let mut at = 0;
    let mut fields = Vec::new();
    while fields.len() < 4 {
        let end = at
            + bytes[at..]
                .iter()
                .position(|b| b.is_ascii_whitespace())
                .unwrap();
        fields.push(String::from_utf8(bytes[at..end].to_vec()).unwrap());
        at = end + 1;
    }
    (
        fields[1].parse().unwrap(),
        fields[2].parse().unwrap(),
        bytes[at..].to_vec(),
    )
}

/// The pixels that differ between two runs' cutoff `n`, as (x, y).
fn changed(a: &Path, b: &Path, n: usize) -> Vec<(usize, usize)> {
    let (w, h, pa) = pixels(a, n);
    let (_, _, pb) = pixels(b, n);
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) * 3;
            if pa[i..i + 3] != pb[i..i + 3] {
                out.push((x, y));
            }
        }
    }
    out
}

/// An accuracy group the tracker takes as a good position: the aircraft's ghost can be kept.
const GOOD_POSITION: &str = "\tACCURACY\t3000\t-\t0\tOK";

/// Where the ghost and its tag are in the 1200 by 604 frame (found by looking at the frame): the
/// 800 px frame's box, 425 to 575, moved 200 px right and 4 px down with the scope's centre.
fn in_ghost_box(&(x, y): &(usize, usize)) -> bool {
    (625..=775).contains(&x) && (414..=444).contains(&y)
}

/// The track-loss row's lines.
fn on_row(&(_, y): &(usize, usize)) -> bool {
    (244..=257).contains(&y)
}

// A ghost is drawn when the aircraft is inside, with everything else of the frame the same as the
// run without the config: every row of the frame report (alerts, probe, data blocks, selection,
// ownership, lists) is equal but the frame digest, and the pixels that differ are the ghost and its
// tag, and the track-loss row stays empty while every ghost is drawn.
// REQ: OA-DSP-130
#[test]
fn a_ghost_is_drawn_and_nothing_else_of_the_frame_changes() {
    let (on, off) = (temp("draw-on"), temp("draw-off"));
    let rows = rows_with(6, GOOD_POSITION);
    run_rows(&on, Some(config(FILE)), &rows);
    run_rows(&off, None, &rows);
    for n in 1..=6 {
        assert_eq!(report(&on, n), report(&off, n), "frame {n}");
    }
    let diff = changed(&on, &off, 6);
    assert!(diff.len() > 100, "the ghost and its row are drawn");
    // Every ghost is drawn, so the track-loss row (red is for alerts) shows nothing.
    assert!(diff.iter().all(in_ghost_box), "{:?}", &diff[..20]);
    // The ghost itself: pixels of the fix colour in the ghost's box, which the run without the
    // config does not have.
    assert!(diff
        .iter()
        .any(|&(x, y)| (625..=775).contains(&x) && (414..=444).contains(&y)));
    // The config's own digest is the only other record of the log.
    for dir in [&on, &off] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// The altitude limits at the session: the aircraft is at 10,000 ft. A floor of 10,000 or a ceiling
// of 10,000 keeps the ghost; a floor of 10,001 or a ceiling of 9,999 leaves the region, so the frame
// is the frame of the run without the config, byte for byte (nothing to say, no row).
// REQ: OA-DSP-130, OA-FLT-064
#[test]
fn the_altitude_limits_decide_the_ghost_at_the_foot() {
    let rows = rows_with(6, GOOD_POSITION);
    let off = temp("alt-off");
    run_rows(&off, None, &rows);
    for (floor, ceiling, drawn) in [
        (10_000, 20_000, true),
        (10_001, 20_000, false),
        (0, 10_000, true),
        (0, 9_999, false),
    ] {
        let dir = temp(&format!("alt-{floor}-{ceiling}"));
        let text = FILE.replace(
            "floor_ft=-2000 ceiling_ft=60000",
            &format!("floor_ft={floor} ceiling_ft={ceiling}"),
        );
        run_rows(&dir, Some(config(&text)), &rows);
        let diff = changed(&dir, &off, 6);
        assert_eq!(!diff.is_empty(), drawn, "{floor} {ceiling}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    let _ = std::fs::remove_dir_all(&off);
}

// The ghost goes when the aircraft leaves: its last reports are 50 km north, outside every region.
// REQ: OA-DSP-130
#[test]
fn the_ghost_is_gone_when_the_aircraft_leaves() {
    let mut text = String::from("OA-RS\t1\n");
    for (n, second) in (1..=8_i64).enumerate() {
        let t = second * SECOND;
        let lat = if second <= 4 {
            413_000_000
        } else {
            417_500_000
        };
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t{lat}\t-859958000\t10000\t0\t0\t0\tCALLSIGN\tABC101{GOOD_POSITION}\n",
            n + 1,
            1
        ));
    }
    let (on, off) = (temp("leave-on"), temp("leave-off"));
    run_rows(&on, Some(config(FILE)), &text);
    run_rows(&off, None, &text);
    assert!(
        changed(&on, &off, 4).iter().any(in_ghost_box),
        "drawn while inside"
    );
    // After the jump the old track coasts or waits for a second report: no ghost is drawn from a
    // position nobody trusts, and the row says why. Only the row differs from the run without.
    let gone = changed(&on, &off, 8);
    assert!(!gone.iter().any(in_ghost_box), "gone when it has left");
    assert!(gone.iter().all(on_row));
    for dir in [&on, &off] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

// A replay from the log draws the same frames: the evidence of the replay matches the run's, frame
// digests included.
// REQ: OA-DSP-130, OA-REG-078
#[test]
fn a_replay_draws_the_same_frames_with_a_ghost() {
    let dir = temp("replay-draw");
    let c = config(FILE);
    let log = run_rows(&dir, Some(c), &rows_with(6, GOOD_POSITION));
    let report = replay(&log, Some(c)).expect("the same file replays");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

// A ghost can be up to 20 km from its aircraft, so an aircraft at the picture's right edge has a
// ghost outside it. Pair: two approaches on one course, 10 km apart, so the ghost is the aircraft
// moved 10 km east. The aircraft is 3 pixels inside the right edge (found with the display's own
// projection) and its ghost is outside; the ghost is not drawn and is counted off the picture on
// the status row, and nothing else of the frame changes.
// REQ: OA-DSP-130
#[test]
fn a_ghost_off_the_picture_is_counted_when_its_aircraft_is_on_it() {
    use oa_display::project::{project, projection_new};
    let inset = oa_display::status_strip::regional_status_plan()
        .unwrap()
        .top_inset_px();
    let proj = projection_new(410_000_000, -870_000_000, 180.0, 1200, 604, inset).unwrap();
    let x_of = |lon_e7: i32| project(&proj, 413_000_000, lon_e7).unwrap().0;
    // The aircraft's longitude: the first (in steps of 0.001 degree) whose x is 1,197 px or more.
    let aircraft_lon = (-870_000_000..-700_000_000)
        .step_by(10_000)
        .find(|lon| x_of(*lon) >= 1197 * 16)
        .unwrap();
    assert!(
        x_of(aircraft_lon) < 1200 * 16,
        "the aircraft is on the picture"
    );
    let ghost_lon = aircraft_lon + 1_200_000;
    assert!(x_of(ghost_lon) > 1200 * 16, "its ghost is outside it");
    // Approach A's reference point is 300 m (36,000 in 1e-7 degree) west of the aircraft.
    let a_lon = aircraft_lon - 36_000;
    let file = format!(
        "pair\nmode tie\napproach A lat_e7=413000000 lon_e7={a_lon} course_mdeg=270000 length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\napproach B lat_e7=413000000 lon_e7={} course_mdeg=270000 length_m=5000 half_width_m=500 floor_ft=-2000 ceiling_ft=60000\n",
        a_lon + 1_200_000
    );
    let text = rows_with(6, GOOD_POSITION).replace("-859958000", &aircraft_lon.to_string());
    let (on, off) = (temp("edge-on"), temp("edge-off"));
    run_rows(&on, Some(config(&file)), &text);
    run_rows(&off, None, &text);
    let diff = changed(&on, &off, 6);
    assert!(!diff.is_empty(), "the status row says so");
    assert!(
        diff.iter().all(on_row),
        "no ghost is drawn, nothing else changes: {:?}",
        diff.iter()
            .filter(|p| !on_row(p))
            .take(30)
            .collect::<Vec<_>>()
    );
    // The aircraft itself is drawn in both.
    let (w, _, px) = pixels(&off, 6);
    let right_edge = (0..604)
        .any(|y| (1180..1200).any(|x| px[(y * w + x) * 3..(y * w + x) * 3 + 3] != px[0..3]));
    assert!(right_edge, "the aircraft is at the picture's right edge");
    for dir in [&on, &off] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
