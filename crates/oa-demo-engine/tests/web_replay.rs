//! The native half of the web demo's replay parity (OA-DEMO-009): the reference log of each page choice
//! and the frame digests of its replay, printed for `tools/check_web_demo_parity.py`, which compares them
//! with what the wasm module gives for the same logs. The interval of the digests is
//! `OA_WEB_REPLAY_INTERVAL_MS`, 60 s when not set.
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
    let mut sector_sha = [0u8; 32];
    for (n, b) in sector_sha.iter_mut().enumerate() {
        *b = u8::from_str_radix(&SECTOR_SHA256[n * 2..n * 2 + 2], 16).unwrap();
    }
    let assets = Assets {
        cut: &cut,
        cut_sha256: sha,
        sector: &sector,
        sector_sha256: sector_sha,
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
