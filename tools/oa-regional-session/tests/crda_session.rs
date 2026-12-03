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
    }
}

/// One aircraft at 41.3 N 85.9958 W for six cutoffs: about 350 m east of the first approach's
/// reference point, on its centre line.
fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for (n, second) in (1..=6_i64).enumerate() {
        let t = second * SECOND;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t413000000\t-859958000\t10000\t0\t0\t0\tCALLSIGN\tABC101\n",
            n + 1,
            1
        ));
    }
    text
}

fn run(dir: &Path, crda: Option<CrdaConfig>) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: rows().as_bytes(),
            radar: None,
            input_log: Some(&log),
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
// ghost is no aircraft, no alert and no row of any list, and nothing is drawn by this slice. The
// log's first record is the digest and the run's settings name it.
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
    assert_eq!(body(&live_on)[1..], body(&live_off)[..]);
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
            "crda config {} is not the one the log was written under, {}",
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
