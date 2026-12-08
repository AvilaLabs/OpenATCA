//! The native half of the web demo's replay parity (OA-DEMO-009): the reference log of each page choice
//! and the frame digests of its replay, printed for `tools/check_web_demo_parity.py`, which compares them
//! with what the wasm module gives for the same logs. The interval of the digests is
//! `OA_WEB_REPLAY_INTERVAL_MS`, 60 s when not set. A problem report saved by the page (`OA_WEB_REPORT`, the
//! path of its file) is replayed too, every `OA_WEB_REPORT_INTERVAL_MS`, 1 s when not set (OA-DEMO-015).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_demo_engine::web::{reference_log, replay_digests, Assets};
use oa_demo_engine::InputLog;

const CUT_PATH: &str = "../../validation/demo-cut/denver-evaluation-sector-1.oadc";
const CUT_SHA256: &str = "5b300d10eaae2abfd72f5170642c8e1306e6a1a99bc44d31c9fd1a7df8f76209";
const SECTOR_PATH: &str = "../../validation/demo-cut/denver-sector-1.oads";
const SECTOR_SHA256: &str = "ea0f05f29b7ad659dd2fbed968e4b55921fecfb9837894179bad65f101505bcf";
const TERRAIN_PATH: &str = "../../validation/demo-cut/denver-terrain-1.oadt";
const TERRAIN_SHA256: &str = "ad02addf04f73015402826ba663c84f34f62cd7a1fbc737b6f964c1cae494648";
const DEFAULT_INTERVAL_MS: u64 = 60_000;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// REQ: OA-DEMO-009
#[test]
fn the_reference_log_and_replay_digests_of_every_choice_are_printed_for_the_wasm_comparison() {
    let interval = std::env::var("OA_WEB_REPLAY_INTERVAL_MS")
        .map_or(DEFAULT_INTERVAL_MS, |text| text.parse().unwrap());
    let mut sha = [0u8; 32];
    for (n, b) in sha.iter_mut().enumerate() {
        *b = u8::from_str_radix(&CUT_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    let terrain = std::fs::read(TERRAIN_PATH).unwrap();
    let mut sector_sha = [0u8; 32];
    for (n, b) in sector_sha.iter_mut().enumerate() {
        *b = u8::from_str_radix(&SECTOR_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    let assets = Assets {
        cut: &cut,
        cut_sha256: sha,
        sector: &sector,
        sector_sha256: sector_sha,
        terrain: &terrain,
        terrain_sha256: unhex_terrain(),
    };
    for choice in 0..4u32 {
        let log = reference_log(&assets, choice).unwrap();
        let bytes = log.encode().unwrap();
        assert_eq!(InputLog::decode(&bytes).unwrap(), log);
        let digests = replay_digests(&assets, choice, &log, interval).unwrap();
        assert!(digests.len() > 2, "choice {choice}");
        println!("WEBREPLAY log {choice} {}", hex(&bytes));
        for digest in digests {
            println!("WEBREPLAY digest {choice} {}", hex(&digest));
        }
    }
}

/// The text after `"key": ` in a report, up to the closing quote for a string and up to a comma or newline for a
/// number: the page writes each of these keys once, as `JSON.stringify` does.
fn report_field<'a>(report: &'a str, key: &str) -> &'a str {
    let at = report.find(&format!("\"{key}\": ")).unwrap() + key.len() + 4;
    let rest = &report[at..];
    match rest.strip_prefix('"') {
        Some(text) => &text[..text.find('"').unwrap()],
        None => rest[..rest.find([',', '\n']).unwrap()].trim(),
    }
}

// REQ: OA-DEMO-015
#[test]
fn a_report_saved_by_the_page_is_replayed_and_its_frame_digests_printed_for_the_wasm_comparison() {
    let Ok(path) = std::env::var("OA_WEB_REPORT") else {
        return;
    };
    let interval =
        std::env::var("OA_WEB_REPORT_INTERVAL_MS").map_or(1_000, |text| text.parse().unwrap());
    let report = std::fs::read_to_string(path).unwrap();
    let code: u32 = report_field(&report, "code").parse().unwrap();
    let bytes: Vec<u8> = report_field(&report, "log_hex")
        .as_bytes()
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    let log = InputLog::decode(&bytes).unwrap();
    let cut = std::fs::read(CUT_PATH).unwrap();
    let sector = std::fs::read(SECTOR_PATH).unwrap();
    let terrain = std::fs::read(TERRAIN_PATH).unwrap();
    let mut sha = [0u8; 32];
    let mut sector_sha = [0u8; 32];
    for n in 0..32 {
        sha[n] = u8::from_str_radix(&CUT_SHA256[n * 2..n * 2 + 2], 16).unwrap();
        sector_sha[n] = u8::from_str_radix(&SECTOR_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    let assets = Assets {
        cut: &cut,
        cut_sha256: sha,
        sector: &sector,
        sector_sha256: sector_sha,
        terrain: &terrain,
        terrain_sha256: unhex_terrain(),
    };
    let digests = replay_digests(&assets, code, &log, interval).unwrap();
    assert!(digests.len() > 40);
    for digest in digests {
        println!("WEBREPLAY digest report {}", hex(&digest));
    }
}

fn unhex_terrain() -> [u8; 32] {
    let mut sha = [0u8; 32];
    for (n, b) in sha.iter_mut().enumerate() {
        *b = u8::from_str_radix(&TERRAIN_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    sha
}
