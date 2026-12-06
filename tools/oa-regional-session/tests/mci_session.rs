//! The Mode C intruder alert config through the CLI path to a file (OA-DSP-134): off, a run is the
//! run it was; on, every byte of the run's evidence, frames and journal is the same, because the
//! alert draws nothing and logs nothing, and the run's settings name the config. The alerts and
//! their reasons are in the unit tests of `mci_session`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile, RegionalSessionOptions,
    SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::mci_session::{parse_config, MciConfig};
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const FILE: &str = "look_ahead_s 60
base_ft 0
horizontal_m 5000
vertical_ft 1000
";

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-mci-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(mci: Option<MciConfig>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci,
        code_bank: None,
    }
}

fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    for (n, second) in (1..=6).enumerate() {
        let t = second * SECOND;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t413000000\t-859958000\t10000\t0\t0\t0\tCALLSIGN\tABC101\n",
            n + 1,
            1
        ));
    }
    text
}

fn run(dir: &Path, mci: Option<MciConfig>) -> PathBuf {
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
        options(mci),
        None,
    )
    .expect("logged session runs");
    log
}

// With the config, the run's evidence and every frame file are those of the run without it, byte
// for byte (the input log itself carries wall-clock stamps, so it is not compared); only the settings differ, by the config's lines.
// REQ: OA-DSP-134
#[test]
fn a_run_with_the_config_is_the_run_without_it_and_the_settings_name_the_config() {
    let (on_dir, off_dir) = (temp("on"), temp("off"));
    let c = parse_config(FILE.as_bytes()).unwrap();
    let on = run(&on_dir, Some(c));
    let off = run(&off_dir, None);
    assert_eq!(
        oa_sealed::read(evidence_path(&on)).unwrap(),
        oa_sealed::read(evidence_path(&off)).unwrap()
    );
    let mut compared = 0;
    for entry in std::fs::read_dir(off_dir.join("out")).unwrap() {
        let name = entry.unwrap().file_name();
        if name == "settings.tsv" || name == "manifest.tsv" || name == "COMPLETE" {
            continue;
        }
        let path = off_dir.join("out").join(&name);
        if path.is_file() {
            assert_eq!(
                oa_sealed::read(&path).unwrap(),
                oa_sealed::read(on_dir.join("out").join(&name)).unwrap(),
                "{name:?}"
            );
            compared += 1;
        }
    }
    assert!(compared >= 6, "{compared} files compared");
    let settings =
        String::from_utf8(oa_sealed::read(on_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(settings.contains(&format!(
        "mci_config_sha256\t{}\nmci_look_ahead_s\t60\nmci_base_ft\t0 (pressure altitude)\nmci_horizontal_m\t5000\nmci_vertical_ft\t1000\n",
        oa_sha256::to_hex(&c.sha256())
    )));
    let off_settings =
        String::from_utf8(oa_sealed::read(off_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(!off_settings.contains("mci"));
    let _ = std::fs::remove_dir_all(&on_dir);
    let _ = std::fs::remove_dir_all(&off_dir);
}
