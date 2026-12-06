//! The Mode C intruder alert config through the CLI path to a file (OA-DSP-134): off, a run is the
//! run it was; on, every byte of the run's evidence, frames and journal is the same, because the
//! alert draws nothing and logs nothing, and the run's settings name the config. The alerts and
//! their reasons are in the unit tests of `mci_session`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::cli::{
    run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile, RegionalSessionOptions,
    SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::mci_session::{parse_config, MciConfig};
use oa_regional_session::runtime::{
    regional_enable_mci, regional_mci_frame, regional_new, regional_step,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{parse_event_line, ReceiptBatch};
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
    let mut n = 0;
    for second in 1..=6 {
        let t = second * SECOND;
        // Two aircraft 556 m apart; the first has a flight plan, the second has none.
        for (gufi, address, lat) in [(1, "ABC101", 413000000), (2, "ABC102", 413050000)] {
            n += 1;
            text.push_str(&format!(
                "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{:032X}\t{address}\tZAU1\tPOS\t{lat}\t-859958000\t10000\t0\t0\t0\tCALLSIGN\t{address}\n",
                0
            ));
            let _ = gufi;
        }
        if second != 1 {
            continue;
        }
        for body in [
            "FLIGHT\tPLAN\tPLAN00000001\t2",
            "FLIGHT\tADDRESS",
            "FLIGHT\tIDENTITY_PARTIAL\tABC101\t-\t-",
            "FLIGHT\tASSIGNED\t12000",
            "FLIGHT\tOWNER\tSECTOR1",
        ] {
            n += 1;
            text.push_str(&format!(
                "v1\t{t}\t{t}\t{n}\tFLIGHT\t{:032X}\tABC101\tZAU1\t{body}\n",
                1
            ));
        }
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

fn runtime() -> oa_regional_session::runtime::RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut runtime = regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 413000000,
            centre_lon_e7: -860000000,
            range_nm: 180.0,
        },
    )
    .unwrap();
    regional_enable_mci(&mut runtime, &parse_config(FILE.as_bytes()).unwrap()).unwrap();
    runtime
}

/// One aircraft, `ABC101`, flying nowhere, with a nearby untracked aircraft; the flight rows are
/// the caller's. Returns the controlled and untracked counts of the last of six frames.
fn controlled_after(flight_rows: &[(u128, u32, &str)], address: u32) -> (u64, u64) {
    let mut runtime = runtime();
    let event = |t: i64, n: u64, source: &str, gufi: u128, address: u32, body: &str| {
        parse_event_line(&format!(
            "v1\t{t}\t{t}\t{n}\t{source}\t{gufi:032X}\t{address:06X}\tZAU1\t{body}"
        ))
        .unwrap()
    };
    let (mut surveillance, mut flights) = (0, 0);
    let mut last = None;
    for second in 1..=6 {
        let t = second * SECOND;
        let mut events = Vec::new();
        for (a, lat, name) in [
            (address, 413000000, "ABC101"),
            (0xabc102, 413050000, "ABC102"),
        ] {
            surveillance += 1;
            events.push(event(
                t,
                surveillance,
                "SURVEILLANCE",
                0,
                a,
                &format!("POS\t{lat}\t-859958000\t10000\t0\t0\t0\tCALLSIGN\t{name}"),
            ));
        }
        if second == 1 {
            for (gufi, flight_address, plan_body) in flight_rows {
                for body in [
                    plan_body.to_string(),
                    "FLIGHT\tADDRESS".to_string(),
                    "FLIGHT\tIDENTITY_PARTIAL\tABC101\t-\t-".to_string(),
                    "FLIGHT\tASSIGNED\t12000".to_string(),
                    "FLIGHT\tOWNER\tSECTOR1".to_string(),
                ] {
                    flights += 1;
                    events.push(event(t, flights, "FLIGHT", *gufi, *flight_address, &body));
                }
            }
        }
        last = Some(
            regional_step(
                &mut runtime,
                &ReceiptBatch {
                    receipt_ns: t,
                    source_clock_regressions: 0,
                    events,
                },
            )
            .unwrap(),
        );
    }
    let _ = last;
    let frame = regional_mci_frame(&runtime).unwrap();
    (frame.controlled.total(), frame.untracked.total())
}

// The alert's controlled aircraft are those the runtime's own flight association finds: an
// address one live plan names. A cancelled plan, an address two plans claim and an anonymous
// address (above 24 bits) name none, so that track is untracked, as the scope's own tag is.
// REQ: OA-DSP-134
#[test]
fn controlled_is_the_runtimes_flight_association_and_not_every_retained_row() {
    let plan = "FLIGHT\tPLAN\tPLAN00000001\t2";
    let cancelled = "FLIGHT\tPLAN\tPLAN00000001\t5";
    let live = controlled_after(&[(1, 0xabc101, plan)], 0xabc101);
    assert_eq!(live, (1, 1), "a live plan makes the track controlled");
    let ended = controlled_after(&[(1, 0xabc101, cancelled)], 0xabc101);
    assert_eq!(ended, (0, 2), "a cancelled plan names no controlled track");
    let two = controlled_after(
        &[
            (1, 0xabc101, plan),
            (2, 0xabc101, "FLIGHT\tPLAN\tPLAN00000002\t2"),
        ],
        0xabc101,
    );
    assert_eq!(two, (0, 2), "an address two plans claim is ambiguous");
    let anonymous = controlled_after(&[(1, 0x1abc101, plan)], 0x1abc101);
    assert_eq!(anonymous, (0, 2), "an anonymous address names no aircraft");
}
