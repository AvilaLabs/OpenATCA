//! Every input kind the log carries beyond the controller and cutoff set, applied live and
//! rebuilt from the log alone: pair suppression and its expiry, a controller-tool command, the
//! audit chains, set-aside rows, performance steps, an expired take recorded on the entry chain,
//! NAM peer messages and a quarantine handoff.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::alert_control::{AlertControlCommand, AlertControlKind, AlertControlRequest};

use crate::input::{
    EventKind, Identity, InputError, NormalizedEvent, PositionAccuracy, SourceKind,
};
use crate::input_log::{replay_log_with, Evidence, InputSide, LogInput, LoggedSession, Outcome};
use crate::input_log_more::{EntryLog, EntryLogResult, NamLocalEvent, NamReceive, QuarantineAck};
use crate::runtime::{
    regional_new_with_ca_preset_and_profile_for_test, RegionalRuntime, DEFAULT_REGIONAL_RUN_PROFILE,
};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;
use oa_display::core::ctl_tools::CtlCommand;

const S: i64 = 1_000_000_000;
const PRESET: &str = "OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=60000000000\nallow_military_group_suppression=true\ninhibit_max_duration_ns=120000000000\ninhibit_max_start_ahead_ns=0\ninhibit_max_extent_e7=50000000\n";
const ALERT_REGISTRY: &[u8] = b"OACERT-LOCAL-PRINCIPALS-V1\n51\toperate\n52\tmonitor\n";
// The entry chain knows the console units (1, 2) and the alert principals (51 operates, 52 monitors).
const ENTRY_REGISTRY: &[u8] =
    b"OACERT-LOCAL-PRINCIPALS-V1\n1\toperate\n2\toperate\n51\toperate\n52\tmonitor\n";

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
        route_text: Default::default(),
        receipt_ns: second * S,
        source_clock_regressions: 0,
        events: (0..4).map(|k| report(second * S, k)).collect(),
    }
}

/// A cutoff input with a stamp that differs by second, so a changed stamp changes the record.
fn step_input(second: i64) -> LogInput {
    LogInput::Step {
        batch: step(second),
        stamp: stamp(second),
    }
}

fn stamp(second: i64) -> crate::entry_audit::Stamp {
    crate::entry_audit::Stamp {
        wall_ms: 1_700_000_000_000 + second * 1000,
        monotonic_ns: u64::try_from(second * S).unwrap_or(0),
    }
}

fn command(principal: u64, second: i64, request: AlertControlRequest) -> LogInput {
    LogInput::AlertControl(AlertControlCommand {
        principal,
        time_ns: u64::try_from(second * S).unwrap(),
        reason: "SECTOR COORDINATION".to_owned(),
        role: None,
        request,
    })
}

// Derivation: every request and every claimed role (none, monitor, operate, configure) decodes to
// the command that was encoded, using all of the bytes. With a one-byte reason, the role is byte
// 8 + 8 + 4 + 1 = 21 and the request tag is byte 22. Role byte 4 and request tag 5 are the first
// values that name nothing, and each is refused by name.
// REQ: OA-REG-077
#[test]
fn every_alert_command_and_claimed_role_round_trips_through_the_log_codec() {
    use crate::input_log_codec::{CodecError, Dec, Enc};
    use crate::input_log_codec_ext::{decode_alert_command, encode_alert_command};
    use oa_audit_core::Role;
    use oa_safety::inhibit::GroupSuppressPurpose;
    let vertices = vec![(410_000_000, -880_000_000), (420_000_000, -870_000_000)];
    let mut requests = vec![
        pair_suppress(3),
        AlertControlRequest::AreaInhibit {
            vertices: vertices.clone(),
            alt_low_ft: 10_000,
            alt_high_ft: 30_000,
            duration_ns: 4 * S,
        },
        AlertControlRequest::TerrainVolume { volume: 7 },
        AlertControlRequest::TerrainAircraft {
            addr: 0xac_0001,
            case: oa_safety::inhibit::TrackCase::Vfr,
        },
        AlertControlRequest::TerrainAll,
    ];
    for purpose in [
        GroupSuppressPurpose::MilitarySpecialOperation,
        GroupSuppressPurpose::Other,
    ] {
        requests.push(AlertControlRequest::GroupSuppress {
            members: vec![1, 2, 3],
            purpose,
            duration_ns: 6 * S,
        });
    }
    for kind in [
        AlertControlKind::Pair,
        AlertControlKind::Group,
        AlertControlKind::Area,
        AlertControlKind::Terrain,
        AlertControlKind::TerrainAircraft,
        AlertControlKind::TerrainAll,
    ] {
        requests.push(AlertControlRequest::Remove { kind, id: 7 });
    }
    requests.push(AlertControlRequest::Remove {
        kind: AlertControlKind::Emergency,
        id: 7,
    });
    requests.push(AlertControlRequest::EmergencyAcknowledge {
        addr: 0x00ac_0000,
        code: 0o7700,
    });
    requests.push(AlertControlRequest::Remove {
        kind: AlertControlKind::EmergencyMark,
        id: 7,
    });
    requests.push(AlertControlRequest::EmergencyMark { key: 0x00ac_0000 });
    requests.push(AlertControlRequest::EmergencyEnd {
        id: 7,
        selected: None,
        named: Some(*b"UAL101\0\0"),
    });
    requests.push(AlertControlRequest::EmergencyClear {
        id: 7,
        field: crate::emergency_marks::DetailField::Nature,
    });
    requests.push(AlertControlRequest::EmergencyMove {
        id: 7,
        key: 0x00ac_0000,
    });
    requests.push(AlertControlRequest::EmergencyChecked { ids: vec![7] });
    requests.push(AlertControlRequest::EmergencyFlight {
        plan: *b"PLAN00000001",
        callsign: *b"UAL101\0\0",
    });
    requests.push(AlertControlRequest::EmergencyPassed {
        id: 7,
        callsign: [0; 8],
    });
    let text = crate::emergency_marks::DetailText::new(b"SMOKE").unwrap();
    for detail in [
        crate::emergency_marks::Detail::Nature(text),
        crate::emergency_marks::Detail::Wishes(text),
        crate::emergency_marks::Detail::FuelMinutes(45),
        crate::emergency_marks::Detail::Persons(3),
        crate::emergency_marks::Detail::Type(
            crate::emergency_marks::TypeName::new(b"B738").unwrap(),
        ),
    ] {
        requests.push(AlertControlRequest::EmergencyDetail { id: 7, detail });
    }
    let roles = [
        (None, 0),
        (Some(Role::Monitor), 1),
        (Some(Role::Operate), 2),
        (Some(Role::Configure), 3),
    ];
    for request in requests {
        for (role, role_byte) in roles {
            let command = AlertControlCommand {
                principal: 51,
                time_ns: 9,
                reason: "X".to_owned(),
                role,
                request: request.clone(),
            };
            let mut enc = Enc::new();
            encode_alert_command(&mut enc, &command).unwrap();
            let mut bytes = enc.bytes;
            assert_eq!(bytes[21], role_byte);
            let mut dec = Dec::new(&bytes);
            assert_eq!(decode_alert_command(&mut dec), Ok(command));
            assert!(dec.finish().is_ok());
            let tag = bytes[22];
            bytes[21] = 4;
            assert_eq!(
                decode_alert_command(&mut Dec::new(&bytes)),
                Err(CodecError::UnknownTag("claimed role", 4))
            );
            bytes[21] = role_byte;
            bytes[22] = 17;
            assert_eq!(
                decode_alert_command(&mut Dec::new(&bytes)),
                Err(CodecError::UnknownTag("control request", 17))
            );
            assert!(tag <= 16);
        }
    }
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
            registry: ENTRY_REGISTRY.to_vec(),
        },
        LogInput::RefuseUnlisted { rows: 2 },
        LogInput::RefuseRow {
            line: 7,
            kind: InputError::InvalidInteger,
        },
    ];
    out.extend((1..=5).map(step_input));
    out.push(LogInput::StepPerformance {
        batch: step(6),
        envelopes: Vec::new(),
        stamp: stamp(6),
    });
    out.push(LogInput::CtlApply(CtlCommand::Trail(5)));
    // Suppress the open pair for 10 s, refuse a monitor principal, then run past the expiry.
    out.push(command(51, 6, pair_suppress(10)));
    out.push(command(52, 6, pair_suppress(10)));
    out.extend((7..=20).map(step_input));
    out
}

fn row(t: i64, seq: u64, source: &str, flight: u128, address: u32, body: &str) -> NormalizedEvent {
    crate::test_texts::parse(&format!(
        "v1\t{t}\t{t}\t{seq}\t{source}\t{flight:032X}\t{address:06X}\tZAU1\t{body}"
    ))
    .expect("valid synthetic row")
}

fn identity() -> oa_display::interaction::FlightIdentity {
    oa_display::interaction::FlightIdentity {
        gufi: [7; 16],
        aircraft_address: 0x00ab_c101,
        centre: *b"ZAU1",
        plan_id: *b"PLAN00000002",
    }
}

/// A take armed and left past its window, then the expiry recorded on the entry chain.
fn expired_take() -> Vec<LogInput> {
    vec![
        LogInput::Audit(crate::input_log_audit::AuditInput::EntryRule),
        LogInput::TakeArm {
            identity: identity(),
            generation: 3,
            unit: 2,
            now_micros: 1_000_000,
        },
        LogInput::TakeExpire {
            now_micros: 9_000_000,
        },
        LogInput::RecordEntry(EntryLog {
            actor_unit: 2,
            identity: identity(),
            intent: oa_display::interaction::Intent::TakeHandoff(2),
            prior: None,
            new_value: None,
            result: EntryLogResult::Expired,
            time_ns: 21 * 1_000_000_000,
            wall_ms: 1_000,
            monotonic_ns: 5,
        }),
    ]
}

/// The NAM peer session activated and answered, then one filed flight plan.
fn nam_messages() -> Vec<LogInput> {
    use oa_nam::frame::frame;
    use oa_nam::{encode, model as nam_model, parse, session, Aerodrome, Field13, Field16, Hhmm};
    let local = oa_nam::Facility(*b"CZWG");
    let peer = oa_nam::Facility(*b"KZMP");
    let irs = nam_model::bare(nam_model::Header {
        kind: oa_nam::Kind::Irs,
        id: nam_model::MsgId {
            sender: peer,
            receiver: local,
            number: 0,
        },
        reference: Some(nam_model::MsgId {
            sender: local,
            receiver: peer,
            number: 0,
        }),
    });
    let mut fpl = parse(b"(FPLCZUL/KZBW043-N12345-IG-C172/L-SD/C-CYST2055-N0120F350 CYSC DCT KMPV-KMPV0053-EET/KZBW0003)").unwrap();
    fpl.header.id.sender = peer;
    fpl.header.id.receiver = local;
    fpl.header.id.number = 1;
    fpl.f13 = Some(Field13 {
        aerodrome: Aerodrome(*b"KAAA"),
        time: Some(Hhmm {
            hour: 12,
            minute: 0,
        }),
    });
    fpl.f16 = Some(Field16 {
        aerodrome: Aerodrome(*b"KBBB"),
        eet: Some(Hhmm {
            hour: 0,
            minute: 53,
        }),
        alternates: Vec::new(),
    });
    fpl.f15.as_mut().unwrap().route = vec!["FIXA".into(), "FIXB".into()];
    let gufi = 0x1020_3040_5060_7080_90a0_b0c0_d0e0_f001_u128;
    let context = crate::nam_flight::NamFlightContext {
        key: oa_flight::key_gufi(gufi),
        route_key: oa_flight::trajectory::FlightKey {
            gufi: gufi.to_be_bytes(),
            aircraft_address: 0x123456,
            centre: *b"KZMP",
            plan_id: *b"PLAN00000001",
        },
        plan_id: *b"PLAN00000001",
        centre: *b"KZMP",
        plan_status: oa_flight::ST_PROPOSED,
        source_ns: 20_500_000_000,
        receipt_ns: 20_500_000_000,
        response_number: 101,
    };
    let message = |bytes: Vec<u8>, now_ms: u64| {
        LogInput::NamReceive(Box::new(NamReceive {
            frame: bytes,
            now_ms,
            context,
            variations: Vec::new(),
            profile: oa_nam::Profile::Core,
        }))
    };
    vec![
        LogInput::NamPeer(session::default_config(local, peer)),
        LogInput::NamLocal {
            event: NamLocalEvent::Activate,
            now_ms: 0,
        },
        message(frame(&encode(&irs).unwrap()).unwrap(), 1),
        message(frame(&encode(&fpl).unwrap()).unwrap(), 2),
    ]
}

/// A flight whose filed route cannot be read: one item set aside on the flight-data queue.
fn quarantined_route(second: i64) -> LogInput {
    let t = second * S;
    let mut events: Vec<NormalizedEvent> = [
        "FLIGHT\tPLAN\tPLAN00000002\t2",
        "FLIGHT\tADDRESS",
        "FLIGHT\tIDENTITY_PARTIAL\tABC102\t-\t-",
        "FLIGHT\tASSIGNED\t12000",
        "FLIGHT\tOWNER\tSECTOR1",
    ]
    .iter()
    .zip(1..)
    .map(|(body, seq)| row(t, seq, "FLIGHT", 2, 0xabc102, body))
    .collect();
    events.push(row(
        t,
        1,
        "ROUTE",
        2,
        0xabc102,
        "FILED_ROUTE\tPLAN00000002\tFIXB\tTHIS IS NOT A ROUTE",
    ));
    events.push(report(t, 1));
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: crate::test_texts::compact(&mut events),
            receipt_ns: t,
            source_clock_regressions: 0,
            events,
        },
        stamp: stamp(t / S),
    }
}

/// The live half of the two-node test: every input kind, the quarantine handoff last.
fn run_live(live: &mut LoggedSession<Vec<u8>>) -> (Vec<Evidence>, usize) {
    let mut evidence = Vec::new();
    let mut inputs = inputs();
    inputs.extend(expired_take());
    inputs.extend(nam_messages());
    inputs.extend((21..=22).map(step_input));
    for input in &inputs {
        let applied = live.apply(input).unwrap();
        assert!(
            !matches!(input, LogInput::Step { .. }) || applied.frame.is_some(),
            "a cutoff gives a frame: {}",
            applied.evidence.line()
        );
        if let Outcome::Nam(result) = &applied.outcome {
            if let Some(flight) = &result.1 {
                assert!(
                    flight.applied,
                    "the filed plan is applied: {:?}",
                    flight.rejection
                );
            }
        }
        evidence.push(applied.evidence);
    }
    let set_aside = live.apply(&quarantined_route(23)).unwrap();
    assert!(
        set_aside.frame.is_some(),
        "no frame: {}",
        set_aside.evidence.line()
    );
    assert!(!set_aside
        .frame
        .as_ref()
        .unwrap()
        .quarantine
        .records
        .is_empty());
    let source = oa_quarantine::InputSource::FlightData;
    let identity = crate::runtime::regional_quarantine_front(&live.runtime, source)
        .unwrap()
        .expect("an item waits on the flight-data queue");
    evidence.push(set_aside.evidence);
    let ack = LogInput::QuarantineAck(Box::new(QuarantineAck {
        identity,
        principal: 51,
        time_ns: 24 * 1_000_000_000,
        manual_handoff_ref: "manual-case-51".to_owned(),
        registry: ALERT_REGISTRY.to_vec(),
    }));
    let applied = live.apply(&ack).unwrap();
    assert!(
        matches!(applied.outcome, Outcome::Ack(_)),
        "{:?}",
        applied.evidence
    );
    evidence.push(applied.evidence);
    (evidence, inputs.len())
}

// REQ: OA-REG-077
#[test]
fn every_input_kind_replays_identically_with_the_audit_chain_rebuilt() {
    let live_dir = temp_dir("live");
    let mut live = LoggedSession::new(runtime(), Vec::new(), 10_000, 1 << 28).unwrap();
    *live.side_mut() = InputSide::in_dir(&live_dir);
    let (evidence, count) = run_live(&mut live);
    let live_chain = crate::runtime::regional_entry_checkpoint(&live.runtime).unwrap();
    // The accepted command is audited on the entry chain, whose position its evidence carries;
    // the monitor principal is refused before any record.
    // The accepted command, its refusal, the controller-tool command and the expiry all show.
    assert!(
        matches!(&evidence[10], Evidence::Done(text) if text.starts_with("accepted") && text.contains("chain=1:"))
    );
    assert!(matches!(&evidence[11], Evidence::Refused(text) if text.contains("audited=")));
    assert!(matches!(&evidence[9], Evidence::Control(_)));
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
    // The expired take is a take result and an entry-chain record; the NAM filing, the
    // quarantine item and its handoff each show in the evidence.
    assert!(matches!(&evidence[count - 8], Evidence::Take(text) if text.contains("Some")));
    // The entry chain took the record: it has a sequence, not the `-` of a session with none.
    assert!(matches!(&evidence[count - 7], Evidence::Done(sequence) if sequence != "-"));
    assert!(
        matches!(&evidence[count - 3], Evidence::Done(text) if text.starts_with("nam message"))
    );
    assert!(evidence.iter().any(
        |item| matches!(item, Evidence::Done(text) if text.starts_with("quarantine acknowledged"))
    ));
    let bytes = live.into_log().into_inner();

    let replay_dir = temp_dir("replay");
    let mut side = InputSide::in_dir(&replay_dir);
    let mut fresh = runtime();
    let replayed = replay_log_with(&mut fresh, &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);
    assert_eq!(
        crate::runtime::regional_entry_checkpoint(&fresh),
        Some(live_chain)
    );
    // The NAM message rebuilt the same filed flight from the log alone.
    assert_eq!(
        crate::runtime::regional_flight_reclamation_counts(&fresh).0,
        2
    );
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&replay_dir);
}

/// The NAM message of `nam_messages` again, with magnetic-variation sources beside it.
fn nam_with_variations() -> LogInput {
    let LogInput::NamReceive(mut message) = nam_messages().pop().unwrap() else {
        unreachable!("the last NAM input is a received message")
    };
    use oa_airspace::core::route::Label;
    fn label<const N: usize>(text: &str) -> Label<N> {
        let mut bytes = [0u8; N];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        Label {
            bytes,
            len: u8::try_from(text.len()).unwrap(),
        }
    }
    message.variations = (0..3)
        .map(
            |n| oa_airspace::shell::route_parse::MagneticVariationSource {
                reference: oa_airspace::core::route::FixIdentity {
                    ident: label(&format!("FIX{n}")),
                    region: label("K1"),
                    scope: label(""),
                    class: 1,
                },
                variation_cdeg: -350 + n,
                epoch: (n != 1).then(|| "2025".to_owned()),
                document: "NASR".to_owned(),
                locator: format!("row {n}"),
            },
        )
        .collect();
    LogInput::NamReceive(message)
}

// REQ: OA-REG-076, OA-FLT-061, OA-FLT-063
#[test]
fn every_record_kind_round_trips_through_the_log_with_its_stamp() {
    let identity = identity();
    let mut all = inputs();
    all.extend(expired_take());
    all.extend(nam_messages());
    all.push(nam_with_variations());
    all.push(nam_toc_inputs().pop().unwrap());
    all.push(nam_toc_and_our_aoc_inputs().pop().unwrap());
    all.push(quarantined_route(23));
    all.extend([
        LogInput::Select {
            address: 0xabc101,
            generation: 3,
            identity: Some(identity),
        },
        LogInput::Select {
            address: 0xabc102,
            generation: 4,
            identity: None,
        },
        LogInput::Deselect,
        LogInput::ClearSelection,
        LogInput::Console("INPUT ASSIGNED 15000".into()),
        LogInput::TakeArm {
            identity,
            generation: 2,
            unit: 1,
            now_micros: 9,
        },
        LogInput::TakeConfirm { now_micros: 10 },
        LogInput::TakeExpire { now_micros: 11 },
        LogInput::TakeCancel,
        LogInput::EnableSyntheticMsaw,
        command(1, 7, pair_suppress(10)),
        LogInput::EnableMsaw { cutoff_ms: -4 },
        LogInput::SetPosition {
            pitch_um: 250,
            distance_mm: 600,
            brightness_pct: Some(80),
        },
        LogInput::SetPosition {
            pitch_um: 50,
            distance_mm: 2000,
            brightness_pct: None,
        },
        LogInput::QuarantineAck(Box::new(QuarantineAck {
            identity: oa_quarantine::InputIdentity {
                source: oa_quarantine::InputSource::FlightData,
                source_instance: 1,
                item_id: 2,
            },
            principal: 51,
            time_ns: 24 * S as u64,
            manual_handoff_ref: "manual-case-51".to_owned(),
            registry: ALERT_REGISTRY.to_vec(),
        })),
        LogInput::Hold(crate::holds::HoldCommand {
            principal: 1,
            time_ns: 25 * S,
            request: crate::holds::HoldRequest::Cancel {
                flight: oa_flight::key_gufi(7),
                version: 2,
            },
        }),
        LogInput::Sector(crate::sectors::SectorCommand {
            principal: 1,
            time_ns: 26 * S,
            request: crate::sectors::SectorRequest::Move {
                sectors: vec![*b"ZAU25\0\0\0", *b"ZAU26\0\0\0"],
                to: *b"POS2\0\0\0\0",
                version: 3,
            },
        }),
        LogInput::EnableRouteConform(crate::route_conform::RouteConformSetup {
            limit_mm: u32::MAX,
            raise_after: 255,
            clear_after: 1,
            gap_s: u32::MAX,
            work_cap: u16::MAX,
        }),
        LogInput::CrdaConfig { sha256: [0xA7; 32] },
        LogInput::CodeBank { sha256: [0xA8; 32] },
        LogInput::WakeConfig {
            sha256: [0xA9; 32],
            table_sha256: [0x5C; 32],
        },
        LogInput::Step {
            batch: step(30),
            stamp: crate::entry_audit::Stamp {
                wall_ms: i64::MIN,
                monotonic_ns: u64::MAX,
            },
        },
    ]);
    let adaptation = [9u8; 32];
    let mut writer =
        crate::input_log::InputLogWriter::new(Vec::new(), adaptation, 1000, 1 << 28).unwrap();
    for input in &all {
        writer.append(input).unwrap();
    }
    let bytes = writer.into_inner();
    let mut reader = crate::input_log::LogReader::new(&bytes, &adaptation).unwrap();
    for (index, input) in all.iter().enumerate() {
        let (sequence, decoded) = reader.next_record().unwrap().unwrap();
        assert_eq!(sequence, index as u64);
        assert_eq!(&decoded, input, "record {index}");
    }
    assert!(reader.next_record().unwrap().is_none());
    // A different stamp is a different record.
    let restamped = LogInput::Step {
        batch: step(30),
        stamp: stamp(31),
    };
    assert_ne!(restamped, all[all.len() - 1]);
}

/// A console suppression of the open pair, a refused removal, and cutoffs past the expiry. With
/// `log_the_command` false the suppression is left out, as when a caller goes round the log.
fn console_controls(log_the_command: bool) -> Vec<LogInput> {
    let mut out = vec![LogInput::SetAudit {
        registry: ENTRY_REGISTRY.to_vec(),
    }];
    out.extend((1..=6).map(step_input));
    if log_the_command {
        out.push(command(1, 6, pair_suppress(10)));
    }
    out.push(command(
        1,
        6,
        AlertControlRequest::Remove {
            kind: crate::alert_control::AlertControlKind::Pair,
            id: 99,
        },
    ));
    out.extend((7..=20).map(step_input));
    out
}

// A console alert control is audited on the entry chain, changes the alert state, and is rebuilt
// from the log alone: the same evidence, frame for frame, and the same entry chain. A log without
// the command gives different evidence.
// REQ: OA-REG-077, OA-CA-061
#[test]
fn a_console_alert_control_replays_from_the_log_with_its_entry_chain() {
    let live_dir = temp_dir("console-live");
    let mut live = LoggedSession::new(runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    *live.side_mut() = InputSide::in_dir(&live_dir);
    let mut evidence = Vec::new();
    let mut outcomes = Vec::new();
    for input in &console_controls(true) {
        let applied = live.apply(input).unwrap();
        evidence.push(applied.evidence);
        if let Outcome::AlertControl(outcome) = applied.outcome {
            outcomes.push(*outcome);
        }
    }
    assert_eq!(outcomes.len(), 2);
    let receipt = outcomes[0].as_ref().unwrap();
    assert!(!receipt.removed);
    assert_eq!((receipt.start_ns, receipt.end_ns), (6 * S, 16 * S));
    assert!(outcomes[1].is_err());
    assert!(
        matches!(&evidence[7], Evidence::Done(text) if text.starts_with("accepted") && text.contains("chain=1:"))
    );
    assert!(matches!(&evidence[8], Evidence::Refused(text) if text.contains("audited=")));
    let chain = crate::runtime::regional_entry_checkpoint(&live.runtime).unwrap();
    let bytes = live.into_log().into_inner();

    let replay = |bytes: &[u8], tag: &str| {
        let dir = temp_dir(tag);
        let mut side = InputSide::in_dir(&dir);
        let mut fresh = runtime();
        let replayed = replay_log_with(&mut fresh, &mut side, bytes).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let chain = crate::runtime::regional_entry_checkpoint(&fresh).unwrap();
        (replayed, chain)
    };
    assert_eq!(replay(&bytes, "console-replay"), (evidence.clone(), chain));

    let mut without = LoggedSession::new(runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    let without_dir = temp_dir("console-without");
    *without.side_mut() = InputSide::in_dir(&without_dir);
    for input in &console_controls(false) {
        without.apply(input).unwrap();
    }
    let (missing, _) = replay(&without.into_log().into_inner(), "console-missing");
    assert_ne!(missing.last(), evidence.last());
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&without_dir);
}

/// A cutoff with aircraft 0 squawking 7700 and an ADS-B emergency status event for aircraft 2, so
/// the log holds both new emergency inputs.
fn emergency_step_input(second: i64) -> LogInput {
    let mut batch = step(second);
    if let Some(EventKind::Position { squawk, .. }) = batch.events.first_mut().map(|e| &mut e.kind)
    {
        *squawk = Some(0o7700);
    }
    let mut status = report(second * S, 2);
    status.sequence += 50;
    status.identity.flight_gufi = 0;
    status.kind = EventKind::EmergencyStatus { status: 5 };
    batch.events.push(status);
    LogInput::Step {
        batch,
        stamp: stamp(second),
    }
}

// An ADS-B emergency status event and a controller's acknowledgment of an emergency alert are
// logged, and the log alone rebuilds the same evidence frame for frame and the same entry chain; a
// log without the acknowledgment gives different evidence. A log that holds no emergency input is
// the one it was before them (the codec tests pin every earlier tag's bytes).
// REQ: OA-REG-077, OA-CA-086, OA-ADSB-179
#[test]
fn an_emergency_status_and_its_acknowledgment_replay_from_the_log_with_their_entry_chain() {
    let inputs = |acknowledge: bool| {
        let mut out = vec![LogInput::SetAudit {
            registry: ENTRY_REGISTRY.to_vec(),
        }];
        out.extend((1..=6).map(emergency_step_input));
        if acknowledge {
            out.push(command(
                1,
                6,
                AlertControlRequest::EmergencyAcknowledge {
                    addr: 0x00ac_0000,
                    code: 0o7700,
                },
            ));
        }
        out.extend((7..=12).map(emergency_step_input));
        out
    };
    let live_dir = temp_dir("emergency-live");
    let mut live = LoggedSession::new(runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    *live.side_mut() = InputSide::in_dir(&live_dir);
    let mut evidence = Vec::new();
    let mut accepted = false;
    for input in &inputs(true) {
        let applied = live.apply(input).unwrap();
        evidence.push(applied.evidence);
        if let Outcome::AlertControl(outcome) = applied.outcome {
            accepted = outcome.is_ok();
        }
    }
    assert!(
        accepted,
        "the acknowledgment of the listed alert is accepted"
    );
    let chain = crate::runtime::regional_entry_checkpoint(&live.runtime).unwrap();
    let bytes = live.into_log().into_inner();
    let replay = |bytes: &[u8], tag: &str| {
        let dir = temp_dir(tag);
        let mut side = InputSide::in_dir(&dir);
        let mut fresh = runtime();
        let replayed = replay_log_with(&mut fresh, &mut side, bytes).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let chain = crate::runtime::regional_entry_checkpoint(&fresh).unwrap();
        (replayed, chain)
    };
    assert_eq!(
        replay(&bytes, "emergency-replay"),
        (evidence.clone(), chain)
    );
    let mut without = LoggedSession::new(runtime(), Vec::new(), 1_000, 1 << 24).unwrap();
    let without_dir = temp_dir("emergency-without");
    *without.side_mut() = InputSide::in_dir(&without_dir);
    for input in &inputs(false) {
        without.apply(input).unwrap();
    }
    let (missing, _) = replay(&without.into_log().into_inner(), "emergency-missing");
    assert_ne!(missing.last(), evidence.last());
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&without_dir);
}

// The operated console changes the runtime only through the input log's functions: outside its tests
// the source lends the runtime mutably to `apply_at_once` and `apply` (the console's two ways of
// applying a logged input, each with the unlogged form the replay uses), to the log's own
// `defer_digests` and `settle` (which take the digests of frames already drawn and change no
// state), to the display-only entry preview and to the display's report of the frame it drew (which
// numbers and builds the report; the engine takes it through the logged input).
// REQ: OA-REG-077
#[test]
fn the_console_lends_its_runtime_only_to_the_logged_input_function() {
    let source = include_str!("operator.rs");
    let console = source.split("#[cfg(test)]").next().unwrap();
    let product = [console, include_str!("operator_folders.rs")].concat();
    let lends: Vec<&str> = product
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("&mut self.runtime"))
        .collect();
    assert_eq!(
        lends,
        [
            "Some(log) => log.apply_at_once(&mut self.runtime, input),",
            "None => apply_with(&mut self.runtime, &mut self.side, input),",
            "log.defer_digests(&mut self.runtime, true)?;",
            "log.settle(&mut self.runtime);",
            "Some(log) => log.apply(&mut self.runtime, input),",
            "None => apply_with(&mut self.runtime, &mut self.side, input),",
            // The loop's pass and the close settle the entries that wait for their records: the
            // inputs they apply (the flush, the apply, the refusal) are logged inputs of the log.
            "if log.entries_waiting(&self.runtime) && log.entries_due(&mut self.runtime) {",
            "log.settle_due(&mut self.runtime);",
            "if !log.drain_entries_until(&mut self.runtime, gate.until) {",
            // A frame no longer shown gives its buffers back for the next; no state is in them.
            "crate::runtime::regional_reclaim(&mut self.runtime, before);",
            // The display's report is made from what the draw placed and numbered by the
            // display; the engine takes it through the logged input.
            "match crate::runtime::regional_display_report(&mut self.runtime, position, latency) {",
            "&mut self.runtime,",
            // The weather thread's decoded grid is staged for the record that follows it, which
            // is a logged input and names the grid's file by digest.
            "let input = crate::weather::take(&mut self.runtime, event);",
            // The altimeter folder's watcher is taken from the terrain warning service, which
            // changes no state of it: what the folder gave is applied as logged inputs.
            "for input in crate::msaw_bridge::altimeter::poll(&mut self.runtime, receipt_ns, log, wait) {",
            // The notice folder's watcher, likewise, of the special use areas.
            "for input in crate::notam_sua::poll(&mut self.runtime, receipt_ns, log, wait) {",
        ]
    );
    assert!(product.contains("regional_entry_preview(\n            &mut self.runtime,"));
}

// REQ: OA-REG-076
#[test]
fn audit_and_manifest_inputs_without_a_path_are_refused_not_dropped() {
    let mut session = LoggedSession::new(runtime(), Vec::new(), 100, 1 << 20).unwrap();
    for input in [
        LogInput::SetAudit {
            registry: ENTRY_REGISTRY.to_vec(),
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

// The position profile record is tag 25, and a brightness byte without its flag is refused.
// REQ: OA-DSP-127
#[test]
fn the_position_record_is_tag_25_and_a_stray_brightness_byte_is_refused() {
    let with = LogInput::SetPosition {
        pitch_um: 250,
        distance_mm: 600,
        brightness_pct: Some(80),
    };
    let (kind, body) = crate::input_log::encode_input(&with).unwrap();
    assert_eq!((kind, body.as_slice()), (25, &[250, 0, 88, 2, 1, 80][..]));
    let without = LogInput::SetPosition {
        pitch_um: 250,
        distance_mm: 600,
        brightness_pct: None,
    };
    let (kind, body) = crate::input_log::encode_input(&without).unwrap();
    assert_eq!((kind, body.as_slice()), (25, &[250, 0, 88, 2, 0, 0][..]));
    let stray = [250, 0, 88, 2, 0, 80];
    assert!(crate::input_log::decode_input(25, &stray).is_err());
}

// A session given a wake config refuses a log with no wake config record before its first step,
// and a log that has one replays; a session with none replays the log written without one.
// REQ: OA-DSP-155
#[test]
fn a_log_without_the_wake_record_is_refused_by_a_session_given_a_config() {
    let config =
        crate::wake_session::parse_config(crate::wake_session_tests::GOOD.as_bytes()).unwrap();
    let written = |first: Option<LogInput>| {
        let mut live = LoggedSession::new(runtime(), Vec::new(), 100, 1 << 20).unwrap();
        for input in first.into_iter().chain([step_input(21), step_input(22)]) {
            live.apply(&input).unwrap();
        }
        live.into_log().into_inner()
    };
    let wake_runtime = || {
        let mut r = runtime();
        crate::runtime::regional_enable_wake(&mut r, &config).unwrap();
        r
    };
    let without = written(None);
    let error = replay_log_with(&mut wake_runtime(), &mut InputSide::none(), &without).unwrap_err();
    assert_eq!(error.record, 0);
    assert_eq!(
        error.reason,
        "this session was given a wake config and the log has no wake config record; the log was written without one"
    );
    // A log of setup records alone is refused at its end, at the next record's position.
    let setup_only = {
        let mut live = LoggedSession::new(runtime(), Vec::new(), 100, 1 << 20).unwrap();
        live.apply(&LogInput::CodeBank { sha256: [0; 32] }).unwrap();
        live.into_log().into_inner()
    };
    let error =
        replay_log_with(&mut wake_runtime(), &mut InputSide::none(), &setup_only).unwrap_err();
    assert_eq!(error.record, 1);
    assert!(error.reason.contains("no wake config record"), "{error:?}");
    assert!(replay_log_with(&mut runtime(), &mut InputSide::none(), &without).is_ok());
    // With the record, in a session that holds the config, the log replays.
    let mut live = LoggedSession::new(wake_runtime(), Vec::new(), 100, 1 << 20).unwrap();
    for input in [
        LogInput::WakeConfig {
            sha256: config.sha256(),
            table_sha256: crate::wake_session::table_sha256(),
        },
        step_input(21),
    ] {
        live.apply(&input).unwrap();
    }
    let with = live.into_log().into_inner();
    let replayed = replay_log_with(&mut wake_runtime(), &mut InputSide::none(), &with).unwrap();
    assert_eq!(replayed.len(), 2);
    assert!(matches!(&replayed[0], Evidence::Done(text) if text.starts_with("wake config ")));
}

/// The flight the NAM FPL of `nam_messages` filed, given an owner by the flight feed, then a TOC
/// for it from the peer: the handoff message the runtime applies and the log carries.
fn nam_toc_inputs() -> Vec<LogInput> {
    use oa_nam::frame::frame;
    let mut inputs = nam_messages();
    let LogInput::NamReceive(fpl) = inputs.last().cloned().unwrap() else {
        unreachable!("the last NAM input is a received message")
    };
    let gufi = 0x1020_3040_5060_7080_90a0_b0c0_d0e0_f001_u128;
    let t = 21 * S;
    let mut events = vec![row(
        t,
        1,
        "FLIGHT",
        gufi,
        0x123456,
        "FLIGHT\tOWNER\tKZMP4200",
    )];
    events.push(report(t, 1));
    inputs.push(LogInput::Step {
        batch: ReceiptBatch {
            route_text: crate::test_texts::compact(&mut events),
            receipt_ns: t,
            source_clock_regressions: 0,
            events,
        },
        stamp: stamp(21),
    });
    let mut toc =
        oa_nam::parse(b"(TOCKZMP/CZWG802KZMP/CZWG801-N12345-KAAA1500-KBBB)").expect("TOC parses");
    toc.header.id = oa_nam::model::MsgId {
        sender: oa_nam::Facility(*b"KZMP"),
        receiver: oa_nam::Facility(*b"CZWG"),
        number: 2,
    };
    toc.header.reference = Some(oa_nam::model::MsgId {
        sender: oa_nam::Facility(*b"KZMP"),
        receiver: oa_nam::Facility(*b"CZWG"),
        number: 1,
    });
    let mut context = fpl.context;
    context.source_ns = 22 * S;
    context.receipt_ns = 22 * S;
    context.response_number = 102;
    inputs.push(LogInput::NamHandoff(Box::new(
        crate::input_log_more::NamHandoffReceive {
            frame: frame(&oa_nam::encode(&toc).unwrap()).unwrap(),
            now_ms: 22_000,
            sent: false,
            request: crate::nam_flight::NamHandoffRequest {
                context,
                map: crate::nam_flight::NamHandoffMap {
                    expected_destination_sector: Some(*b"1A"),
                    origin_unit: *b"KZMP4200",
                    destination_unit: *b"CZWG1A00",
                    rla_route: Some(crate::nam_handoff::RlaRoute {
                        facility: *b"CZWG",
                        sector: Some(*b"1A"),
                        unit: *b"CZWG1A00",
                    }),
                },
            },
        },
    )));
    inputs
}

// REQ: OA-A7-011, OA-REG-077
#[test]
fn a_nam_handoff_message_is_applied_live_and_replays_to_the_same_transfer() {
    let live_dir = temp_dir("handoff-live");
    let mut live = LoggedSession::new(runtime(), Vec::new(), 10_000, 1 << 28).unwrap();
    *live.side_mut() = InputSide::in_dir(&live_dir);
    let mut evidence = Vec::new();
    let mut last = None;
    for input in nam_toc_inputs() {
        let applied = live.apply(&input).unwrap();
        evidence.push(applied.evidence);
        last = Some(applied.outcome);
    }
    let Some(Outcome::NamHandoff(result)) = last else {
        unreachable!(
            "the handoff message gives its own outcome: {:?}",
            evidence.last()
        )
    };
    let handoff = result.1.expect("the session admits the TOC");
    assert!(handoff.applied, "{:?}", handoff.refusal);
    assert!(handoff.flight_operation);
    assert_eq!(handoff.reply.unwrap().header.kind, oa_nam::Kind::Lam);
    assert_eq!(
        crate::runtime::regional_nam_transfer_count(&live.runtime),
        1
    );
    let bytes = live.into_log().into_inner();

    let replay_dir = temp_dir("handoff-replay");
    let mut side = InputSide::in_dir(&replay_dir);
    let mut fresh = runtime();
    let replayed = replay_log_with(&mut fresh, &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);
    assert_eq!(crate::runtime::regional_nam_transfer_count(&fresh), 1);
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&replay_dir);
}

// REQ: OA-A7-011
#[test]
fn a_nam_handoff_record_is_tag_39_and_decodes_to_what_was_encoded() {
    for record in [nam_toc_inputs().pop().unwrap(), {
        let LogInput::NamHandoff(mut message) = nam_toc_inputs().pop().unwrap() else {
            unreachable!("the last input is a handoff")
        };
        // No sector and no RLA route.
        message.request.map.expected_destination_sector = None;
        message.request.map.rla_route = None;
        LogInput::NamHandoff(message)
    }] {
        let (tag, body) = crate::input_log::encode_input(&record).unwrap();
        assert_eq!(tag, 39);
        assert_eq!(crate::input_log::decode_input(tag, &body).unwrap(), record);
        // Every shorter body is refused, and so is one with a byte after the end.
        for cut in 0..body.len() {
            assert!(
                crate::input_log::decode_input(tag, &body[..cut]).is_err(),
                "{cut}"
            );
        }
        let mut longer = body.clone();
        longer.push(0);
        assert!(crate::input_log::decode_input(tag, &longer).is_err());
    }
}

/// The TOC of `nam_toc_inputs`, then the AOC this centre sends for it, as a handoff record.
fn nam_toc_and_our_aoc_inputs() -> Vec<LogInput> {
    use oa_nam::frame::frame;
    let mut inputs = nam_toc_inputs();
    let LogInput::NamHandoff(toc) = inputs.last().cloned().unwrap() else {
        unreachable!("the last input is a handoff")
    };
    let mut aoc =
        oa_nam::parse(b"(AOCCZWG/KZMP803CZWG/KZMP802-N12345-KAAA1500-KBBB)").expect("AOC parses");
    aoc.header.id = oa_nam::model::MsgId {
        sender: oa_nam::Facility(*b"CZWG"),
        receiver: oa_nam::Facility(*b"KZMP"),
        number: 1,
    };
    aoc.header.reference = Some(oa_nam::model::MsgId {
        sender: oa_nam::Facility(*b"KZMP"),
        receiver: oa_nam::Facility(*b"CZWG"),
        number: 1,
    });
    let mut request = toc.request;
    request.context.source_ns = 23 * S;
    request.context.receipt_ns = 23 * S;
    request.context.response_number = 103;
    request.map.rla_route = None;
    inputs.push(LogInput::NamHandoff(Box::new(
        crate::input_log_more::NamHandoffReceive {
            frame: frame(&oa_nam::encode(&aoc).unwrap()).unwrap(),
            now_ms: 23_000,
            sent: true,
            request,
        },
    )));
    inputs
}

// REQ: OA-A7-011, OA-REG-077
#[test]
fn a_nam_handoff_we_send_completes_the_transfer_live_and_on_replay() {
    let live_dir = temp_dir("handoff-sent-live");
    let mut live = LoggedSession::new(runtime(), Vec::new(), 10_000, 1 << 28).unwrap();
    *live.side_mut() = InputSide::in_dir(&live_dir);
    let mut evidence = Vec::new();
    let mut last = None;
    let mut counts = Vec::new();
    for input in nam_toc_and_our_aoc_inputs() {
        let applied = live.apply(&input).unwrap();
        evidence.push(applied.evidence);
        last = Some(applied.outcome);
        counts.push(crate::runtime::regional_nam_transfer_count(&live.runtime));
    }
    let Some(Outcome::NamHandoffSent(result)) = last else {
        unreachable!(
            "the sent message gives its own outcome: {:?}",
            evidence.last()
        )
    };
    assert!(result.applied, "{:?}", result.refusal);
    assert_eq!(result.reply, None);
    let tail = &counts[counts.len() - 2..];
    assert_eq!(tail, [1, 0], "the TOC opens a row and our AOC frees it");
    let bytes = live.into_log().into_inner();

    let replay_dir = temp_dir("handoff-sent-replay");
    let mut side = InputSide::in_dir(&replay_dir);
    let mut fresh = runtime();
    let replayed = replay_log_with(&mut fresh, &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);
    assert_eq!(crate::runtime::regional_nam_transfer_count(&fresh), 0);
    let _ = std::fs::remove_dir_all(&live_dir);
    let _ = std::fs::remove_dir_all(&replay_dir);
}
