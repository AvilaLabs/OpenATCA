#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::final_monitor::test_support::kord_model;
use crate::route_conform::RouteConformSetup;
use crate::scale_load::LoadVariant;
use crate::scale_run::{centre_for, new_runtime, profile_for};
use oa_runway::adaptation::final_adaptation_parse;

const FINALS: &[u8] = b"OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n";
const INTRUDER: &[u8] = b"look_ahead_s 60\nbase_ft 1000\nhorizontal_m 5000\nvertical_ft 1000\n";

/// A session with every alert net attached.
fn every_net() -> RegionalRuntime {
    let centre = centre_for(LoadVariant::Conus);
    let mut runtime = new_runtime(centre, profile_for(false), true).unwrap();
    let setup = RouteConformSetup {
        limit_mm: 1_000_000,
        raise_after: 2,
        clear_after: 2,
        gap_s: 600,
        work_cap: u16::MAX,
    };
    crate::surveillance::surveillance_enable_route_conform(&mut runtime.surveillance, setup)
        .unwrap();
    let mci = crate::mci_session::parse_config(INTRUDER).unwrap();
    regional_enable_mci(&mut runtime, &mci).unwrap();
    let wake = crate::wake_session::parse_config(crate::wake_session_tests::GOOD.as_bytes());
    regional_enable_wake(&mut runtime, &wake.unwrap()).unwrap();
    let finals = final_adaptation_parse(FINALS, "ZAU").unwrap();
    runtime.final_monitor =
        FinalMonitorSession::configure(&kord_model(), &finals, [7; 32], 128).unwrap();
    runtime
}

fn written(runtime: &RegionalRuntime, part: usize) -> Vec<u8> {
    let mut enc = Enc::new();
    encode_alert_state(runtime, part, &mut enc);
    enc.bytes
}

fn read(into: &mut RegionalRuntime, part: usize, bytes: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    read_alert_state(into, part, &mut dec)?;
    dec.finish()
}

// Derivation: each net's part begins with the word that the net is attached, so the bytes of a
// session with every net are refused by a session with none, part by part, and longer than its.
// REQ: OA-REG-153
#[test]
fn a_session_with_every_net_attached_has_a_state() {
    let runtime = every_net();
    let centre = centre_for(LoadVariant::Conus);
    let mut bare = new_runtime(centre, profile_for(false), false).unwrap();
    let mut into = every_net();
    for part in 0..ALERT_PARTS {
        let bytes = written(&runtime, part);
        read(&mut into, part, &bytes).unwrap();
        assert!(written(&into, part) == bytes, "{}", alert_part_name(part));
    }
    let nets = [
        ("route_conformance", "route.configured"),
        ("terrain_warning", "msaw.configured"),
        ("final_monitor", "final_monitor.configured"),
        ("mode_c_intruder", "mci.configured"),
        ("wake_cues", "wake.configured"),
    ];
    for (at, (name, field)) in nets.into_iter().enumerate() {
        let part = ALERT_PARTS - nets.len() + at;
        assert_eq!(alert_part_name(part), name);
        let bytes = written(&runtime, part);
        assert!(bytes.len() > written(&bare, part).len(), "{name}");
        let refused = read(&mut bare, part, &bytes).unwrap_err().text();
        assert!(refused.contains(field), "{refused}");
    }
}
