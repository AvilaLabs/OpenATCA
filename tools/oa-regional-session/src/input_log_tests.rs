//! Every input kind the log carries beyond the controller and cutoff set, applied live and
//! rebuilt from the log alone: pair suppression and its expiry, a controller-tool command, the
//! audit chains, set-aside rows and performance steps.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::alert_control::{AlertControlCommand, AlertControlRequest};
use crate::input::{
    EventKind, Identity, InputError, NormalizedEvent, PositionAccuracy, SourceKind,
};
use crate::input_log::{replay_log_with, AuditChain, Evidence, InputSide, LogInput, LoggedSession};
use crate::runtime::{
    regional_new_with_ca_preset_and_profile_for_test, RegionalRuntime, DEFAULT_REGIONAL_RUN_PROFILE,
};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_display::core::ctl_tools::CtlCommand;

const S: i64 = 1_000_000_000;
const PRESET: &str = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";
const ALERT_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n";
const ENTRY_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n";

fn runtime() -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = 6;
    profile.surveillance.max_candidate_pairs = 15;
    profile.surveillance.max_open_alerts = 8;
    profile.max_flights = 6;
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    regional_new_with_ca_preset_and_profile_for_test(
        model,
        oa_sha256::sha256(&snapshot),
        *b"ZAU1",
        cfg,
        profile,
        PRESET.as_bytes(),
    )
    .unwrap()
}

/// Aircraft 0 and 1 stand together, as do 2 and 3, half a degree apart: two open conflicts.
fn report(time_ns: i64, k: u32) -> NormalizedEvent {
    NormalizedEvent {
        receipt_ns: time_ns,
        input_receipt_ns: time_ns,
        source_ns: time_ns,
        sequence: u64::try_from(time_ns / S).unwrap() * 100 + u64::from(k),
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0x00ac_0000 + k,
        },
        centre: *b"ZAU1",
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000 + 5_000_000 * i32::try_from(k / 2).unwrap(),
            altitude_ft: Some(20_000),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

fn step(second: i64) -> ReceiptBatch {
    ReceiptBatch {
        receipt_ns: second * S,
        source_clock_regressions: 0,
        events: (0..4).map(|k| report(second * S, k)).collect(),
    }
}

fn command(principal: u64, second: i64, request: AlertControlRequest) -> LogInput {
    LogInput::AlertControl(AlertControlCommand {
        principal,
        time_ns: u64::try_from(second * S).unwrap(),
        reason: "SECTOR COORDINATION".to_owned(),
        request,
    })
}

fn pair_suppress(duration_s: i64) -> AlertControlRequest {
    AlertControlRequest::PairSuppress {
        addr_a: 0x00ac_0000,
        addr_b: 0x00ac_0001,
        duration_ns: duration_s * S,
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-input-log-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn inputs() -> Vec<LogInput> {
    let mut out = vec![
        LogInput::SetAudit {
            chain: AuditChain::Alert,
            registry: ALERT_REGISTRY.to_vec(),
        },
        LogInput::SetAudit {
            chain: AuditChain::Entry,
            registry: ENTRY_REGISTRY.to_vec(),
        },
        LogInput::RefuseUnlisted { rows: 2 },
        LogInput::RefuseRow {
            line: 7,
            kind: InputError::InvalidInteger,
        },
    ];
    out.extend((1..=5).map(|second| LogInput::Step(step(second))));
    out.push(LogInput::StepPerformance {
        batch: step(6),
        envelopes: Vec::new(),
    });
    out.push(LogInput::CtlApply(CtlCommand::Trail(5)));
    // Suppress the open pair for 10 s, refuse a monitor principal, then run past the expiry.
    out.push(command(51, 6, pair_suppress(10)));
    out.push(command(52, 6, pair_suppress(10)));
    out.extend((7..=20).map(|second| LogInput::Step(step(second))));
    out
}

// REQ: OA-REG-006
#[test]
fn every_input_kind_replays_identically_with_the_audit_chain_rebuilt() {
    let live_dir = temp_dir("live");
    let mut live = LoggedSession::new(runtime(), Vec::new(), 10_000, 1 << 28).unwrap();
    *live.side_mut() = InputSide::in_dir(&live_dir);
    let evidence: Vec<Evidence> = inputs()
        .iter()
        .map(|input| live.apply(input).unwrap().evidence)
        .collect();
    let live_chain = live.side_mut().alert_checkpoint().unwrap();
    // The accepted command is audited; the monitor principal is refused before any record.
    assert_eq!(live_chain.count, 1);
    // The accepted command, its refusal, the controller-tool command and the expiry all show.
    assert!(matches!(&evidence[11], Evidence::Done(text) if text.starts_with("accepted")));
    assert!(matches!(&evidence[12], Evidence::Refused(_)));
    assert!(matches!(&evidence[10], Evidence::Control(_)));
    let alerts: Vec<_> = evidence
        .iter()
        .filter_map(|item| match item {
            Evidence::Frame { alerts, .. } => Some(*alerts),
            _ => None,
        })
        .collect();
    assert!(
        alerts.windows(2).any(|pair| pair[0] != pair[1]),
        "the suppression and its expiry change the alert state"
    );
    let bytes = live.into_log().into_inner();

    let replay_dir = temp_dir("replay");
    let mut side = InputSide::in_dir(&replay_dir);
    let replayed = replay_log_with(&mut runtime(), &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);
    assert_eq!(side.alert_checkpoint(), Some(live_chain));
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&replay_dir);
}

// REQ: OA-REG-006
#[test]
fn audit_and_manifest_inputs_without_a_path_are_refused_not_dropped() {
    let mut session = LoggedSession::new(runtime(), Vec::new(), 100, 1 << 20).unwrap();
    for input in [
        LogInput::SetAudit {
            chain: AuditChain::Alert,
            registry: ALERT_REGISTRY.to_vec(),
        },
        command(51, 1, pair_suppress(10)),
        LogInput::EnableMsaw { cutoff_ms: 0 },
    ] {
        let applied = session.apply(&input).unwrap();
        assert!(
            matches!(applied.evidence, Evidence::Refused(_)),
            "{input:?}"
        );
    }
    assert_eq!(session.log().records(), 3);
}
