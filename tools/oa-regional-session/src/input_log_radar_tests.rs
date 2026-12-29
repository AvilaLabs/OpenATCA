//! The radar records of the input log (OA-REG-098): the codec at its edges, the setup check that
//! refuses another table or setting, and a run with radar rebuilt from its log alone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input::{EventKind, Identity, NormalizedEvent, PositionAccuracy, SourceKind};
use crate::input_log::{
    decode_input, encode_input, replay_log_with, Evidence, InputSide, LogInput, LoggedSession,
    MAX_RADAR_ROWS_PER_RECORD,
};
use crate::input_log_codec::CodecError;
use crate::radar_fusion::RadarFusionOptions;
use crate::radar_input::{parse_sites, RadarRow, RadarSites, MAX_RADAR_BLOCK_BYTES, SITES_HEADER};
use crate::runtime::{regional_attach_radar, regional_new_with_profile, RegionalRuntime};
use crate::surveillance::SurveillanceConfig;
use crate::ReceiptBatch;

const S: i64 = 1_000_000_000;
const SHA: [u8; 32] = [0x5A; 32];

fn sites() -> RadarSites {
    let text =
        format!("{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n");
    parse_sites(text.as_bytes()).unwrap()
}

fn runtime(radar: Option<bool>) -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let snapshot = oa_airspace::core::snapshot::encode(&model).unwrap();
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    let mut profile = crate::runtime::DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = 6;
    profile.surveillance.max_candidate_pairs = 15;
    profile.surveillance.max_open_alerts = 8;
    profile.max_flights = 6;
    let mut runtime =
        regional_new_with_profile(model, oa_sha256::sha256(&snapshot), *b"ZAU1", cfg, profile)
            .unwrap();
    if let Some(registration) = radar {
        regional_attach_radar(
            &mut runtime,
            &sites(),
            SHA,
            RadarFusionOptions::new(registration),
        )
        .unwrap();
    }
    runtime
}

fn row(t: i64, sac: u8, len: usize) -> RadarRow {
    RadarRow {
        receipt_ns: t,
        sac,
        sic: 0,
        block: vec![7; len],
    }
}

fn report(second: i64) -> NormalizedEvent {
    NormalizedEvent {
        receipt_ns: second * S,
        input_receipt_ns: second * S,
        source_ns: second * S,
        sequence: u64::try_from(second).unwrap(),
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0xAC_0001,
        },
        centre: *b"ZAU1",
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000 + i32::try_from(second).unwrap() * 20_000,
            altitude_ft: Some(10_000),
            east_mmps: 200_000,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

fn step(second: i64) -> LogInput {
    LogInput::Step {
        batch: ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: second * S,
            source_clock_regressions: 0,
            events: vec![report(second)],
        },
        stamp: crate::entry_audit::Stamp {
            wall_ms: 1_700_000_000_000 + second * 1000,
            monotonic_ns: u64::try_from(second * S).unwrap(),
        },
    }
}

// REQ: OA-REG-098
#[test]
fn the_radar_records_round_trip_at_their_edges() {
    for input in [
        LogInput::RadarSetup {
            sha256: SHA,
            options: RadarFusionOptions::new(false),
        },
        LogInput::RadarSetup {
            sha256: [0; 32],
            options: RadarFusionOptions::new(true),
        },
        LogInput::RadarSetup {
            sha256: SHA,
            options: RadarFusionOptions::new(false).with_primary_paths(true),
        },
        LogInput::Radar(Vec::new()),
        LogInput::Radar(vec![
            row(1, 1, 3),
            row(i64::MAX, 255, MAX_RADAR_BLOCK_BYTES),
        ]),
    ] {
        let (kind, body) = encode_input(&input).unwrap();
        assert!(kind == 34 || kind == 35);
        assert_eq!(decode_input(kind, &body).unwrap(), input);
    }
}

// REQ: OA-REG-098
#[test]
fn a_radar_record_over_its_limits_is_refused_by_the_decoder() {
    // A setup whose options byte names an option there is none of.
    let (_, mut body) = encode_input(&LogInput::RadarSetup {
        sha256: SHA,
        options: RadarFusionOptions::new(true),
    })
    .unwrap();
    *body.last_mut().unwrap() = 4;
    assert_eq!(
        decode_input(34, &body).unwrap_err(),
        CodecError::BadValue("radar options")
    );
    // A block one byte over the limit.
    let long = LogInput::Radar(vec![row(1, 1, MAX_RADAR_BLOCK_BYTES + 1)]);
    let (_, body) = encode_input(&long).unwrap();
    assert_eq!(
        decode_input(35, &body).unwrap_err(),
        CodecError::BadValue("radar block")
    );
    // The most rows is taken; one more is refused.
    let at_limit = LogInput::Radar(vec![row(1, 1, 3); MAX_RADAR_ROWS_PER_RECORD]);
    let (kind, body) = encode_input(&at_limit).unwrap();
    assert_eq!(decode_input(kind, &body).unwrap(), at_limit);
    let over = LogInput::Radar(vec![row(1, 1, 3); MAX_RADAR_ROWS_PER_RECORD + 1]);
    assert_eq!(
        encode_input(&over).unwrap_err(),
        CodecError::BadValue("radar rows")
    );
    // The decoder refuses a count one over the limit on its own, before reading any row.
    let count = u32::try_from(MAX_RADAR_ROWS_PER_RECORD + 1).unwrap();
    assert_eq!(
        decode_input(35, &count.to_le_bytes()).unwrap_err(),
        CodecError::BadValue("radar rows")
    );
    // A body cut short is refused rather than read past its end.
    let (_, body) = encode_input(&LogInput::Radar(vec![row(1, 1, 3)])).unwrap();
    assert!(decode_input(35, &body[..body.len() - 1]).is_err());
}

// REQ: OA-REG-098
#[test]
fn the_setup_names_the_table_and_the_setting_and_a_session_without_radar_refuses_both_records() {
    let setup = |sha256, registration| LogInput::RadarSetup {
        sha256,
        options: RadarFusionOptions::new(registration),
    };
    let mut with = LoggedSession::new(runtime(Some(false)), Vec::new(), 1_000, 1 << 24).unwrap();
    assert!(matches!(
        with.apply(&setup(SHA, false)).unwrap().evidence,
        Evidence::Done(text) if text.contains("registration off")
    ));
    for (sha, registration, why) in [
        ([1; 32], false, "radar site table"),
        (SHA, true, "registration on"),
    ] {
        assert!(matches!(
            with.apply(&setup(sha, registration)).unwrap().evidence,
            Evidence::Refused(text) if text.contains(why)
        ));
    }
    let mut without = LoggedSession::new(runtime(None), Vec::new(), 1_000, 1 << 24).unwrap();
    assert!(matches!(
        without.apply(&setup(SHA, false)).unwrap().evidence,
        Evidence::Refused(text) if text.contains("given none")
    ));
    assert!(matches!(
        without.apply(&LogInput::Radar(vec![row(1, 1, 3)])).unwrap().evidence,
        Evidence::Refused(text) if text.contains("no radar fusion")
    ));
}

/// The inputs of a short run: the setup, then each second's radar rows (a service message and a
/// block the decoder refuses, which the fusion counts and ignores) and its cutoff.
fn run_inputs() -> Vec<LogInput> {
    let mut inputs = vec![LogInput::RadarSetup {
        sha256: SHA,
        options: RadarFusionOptions::new(false),
    }];
    for second in 1..=12 {
        inputs.push(LogInput::Radar(vec![
            row(second * S, 1, 3),
            RadarRow {
                receipt_ns: second * S,
                sac: 1,
                sic: 0,
                block: vec![34, 0, 3],
            },
        ]));
        inputs.push(step(second));
    }
    inputs
}

// A run with radar is rebuilt from its log alone: the same evidence for every input, and the log
// of the replay's own writing is byte for byte the log it was rebuilt from.
// REQ: OA-REG-098
#[test]
fn a_run_with_radar_replays_from_its_log_with_the_same_evidence() {
    let mut live = LoggedSession::new(runtime(Some(false)), Vec::new(), 1_000, 1 << 24).unwrap();
    let evidence: Vec<Evidence> = run_inputs()
        .iter()
        .map(|input| live.apply(input).unwrap().evidence)
        .collect();
    assert!(evidence
        .iter()
        .all(|e| matches!(e, Evidence::Done(_) | Evidence::Frame { .. })));
    let bytes = live.into_log().into_inner();

    let mut fresh = runtime(Some(false));
    let mut side = InputSide::none();
    let replayed = replay_log_with(&mut fresh, &mut side, &bytes).unwrap();
    assert_eq!(replayed, evidence);

    // Given no radar, the same log is refused at its setup record, by name, and its radar
    // records are refused after it: the evidence differs from the live run's at the first input.
    let mut bare = runtime(None);
    let refused = replay_log_with(&mut bare, &mut InputSide::none(), &bytes).unwrap();
    assert!(matches!(&refused[0], Evidence::Refused(text) if text.contains("given none")));
    assert_ne!(refused, evidence);
}

/// The two radars and the aircraft of the key-change run: it flies east from 41 N, 87 W at 200 m/s.
fn two_sites() -> RadarSites {
    let text = format!(
        "{SITES_HEADER}\n1\t0\tA\t40.50000\t-87.80000\t30.0\t5\t200\t0.000\t0.00000\n1\t1\tB\t41.50000\t-86.20000\t30.0\t5\t200\t0.000\t0.00000\n"
    );
    parse_sites(text.as_bytes()).unwrap()
}

const DEG_LON_PER_S: f64 = 200.0 / (111_320.0 * 0.7547);

fn aircraft_at(second: f64) -> (f64, f64) {
    (41.0, -87.0 + DEG_LON_PER_S * (second - 1.0))
}

/// One CAT048 row of the site `site` seeing the aircraft at `t_ns`, with the code 1234 and FL100.
fn plot_row(sites: &RadarSites, site: usize, t_ns: i64) -> RadarRow {
    use oa_asterix::cat048::{Cat048, FlightLevel048, Polar, Trd048};
    use oa_asterix::{encode_block, ms_to_time128, Block, Mode3a, SourceId};
    let list = sites.fusion_sites();
    let geometry = oa_track::radar::radar_geom(&list[site]);
    let (lat, lon) = aircraft_at(t_ns as f64 / 1e9);
    let (range_m, az) = oa_track::radar::polar_of(&geometry, lat, lon, 10_000.0 * 0.3048);
    let row = &sites.rows()[site];
    let rec = Cat048 {
        source: SourceId {
            sac: row.sac,
            sic: row.sic,
        },
        time_of_day: Some(ms_to_time128(u32::try_from(t_ns / 1_000_000).unwrap())),
        descriptor: Some(Trd048 {
            typ: 2,
            simulated: true,
            ..Trd048::default()
        }),
        polar: Some(Polar {
            rho: (range_m / 7.234375).round() as u16,
            theta: ((az / 360.0 * 65_536.0).round() as u32 % 65_536) as u16,
        }),
        mode3a: Some(Mode3a {
            code: 0o1234,
            garbled: false,
            ..Mode3a::default()
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: false,
            garbled: false,
            raw: 400,
        }),
        ..Cat048::default()
    };
    RadarRow {
        receipt_ns: t_ns,
        sac: row.sac,
        sic: row.sic,
        block: encode_block(&Block::Cat048(vec![rec])).unwrap(),
    }
}

/// The inputs of a run in which the radars track the aircraft alone and its ADS-B reports, from
/// `adsb_from` s, name it 0x111111 with the code `code`.
fn key_change_inputs(sites: &RadarSites, adsb_from: i64, code: u16) -> Vec<LogInput> {
    let mut inputs = vec![LogInput::RadarSetup {
        sha256: SHA,
        options: RadarFusionOptions::new(false),
    }];
    for second in 1..=40_i64 {
        // Radar A scans at 1, 6, 11 s and so on, B at 3.5, 8.5 s and so on.
        let mut rows = Vec::new();
        for tenth in ((second - 1) * 10 + 1)..=(second * 10) {
            for (site, phase) in [(0, 10), (1, 35)] {
                if tenth % 50 == phase % 50 {
                    rows.push(plot_row(sites, site, tenth * 100_000_000));
                }
            }
        }
        let t = second * S;
        if !rows.is_empty() {
            inputs.push(LogInput::Radar(rows));
        }
        let mut event = report(second);
        let (lat, lon) = aircraft_at(second as f64);
        if let EventKind::Position {
            latitude_e7,
            longitude_e7,
            squawk,
            ..
        } = &mut event.kind
        {
            *latitude_e7 = (lat * 1e7).round() as i32;
            *longitude_e7 = (lon * 1e7).round() as i32;
            *squawk = Some(code);
        }
        event.identity.aircraft_address = 0x11_1111;
        let events = if second >= adsb_from {
            vec![event]
        } else {
            vec![]
        };
        inputs.push(LogInput::Step {
            batch: ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events,
            },
            stamp: crate::entry_audit::Stamp {
                wall_ms: 1_700_000_000_000 + second * 1000,
                monotonic_ns: u64::try_from(t).unwrap(),
            },
        });
    }
    inputs
}

fn radar_runtime_two_sites() -> RegionalRuntime {
    let mut runtime = runtime(None);
    regional_attach_radar(
        &mut runtime,
        &two_sites(),
        SHA,
        RadarFusionOptions::new(false),
    )
    .unwrap();
    runtime
}

// A radar-only aircraft that ADS-B names changes key in the live run; the log alone rebuilds the
// same changes, the replay check passes on the live evidence, and a run in which the code
// differs, so no change is made, does not match that evidence at the frame of the change.
// REQ: OA-REG-100
#[test]
fn a_replay_reproduces_the_key_changes_and_its_check_says_when_it_does_not() {
    let sites = two_sites();
    let inputs = key_change_inputs(&sites, 20, 0o1234);
    let mut live =
        LoggedSession::new(radar_runtime_two_sites(), Vec::new(), 10_000, 1 << 26).unwrap();
    let lines: Vec<String> = inputs
        .iter()
        .enumerate()
        .map(|(record, input)| format!("{record}\t{}", live.apply(input).unwrap().evidence.line()))
        .collect();
    let (changes, unlogged) = crate::runtime::regional_key_rename_log(&live.runtime);
    let changes = changes.to_vec();
    assert_eq!(unlogged, 0);
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].new, 0x11_1111);
    let bytes = live.into_log().into_inner();
    let evidence = lines.join("\n") + "\n";

    // The replay of the log reproduces the changes and the evidence of every record.
    let mut fresh = radar_runtime_two_sites();
    let compared = crate::input_log_file::replay_check(
        &mut fresh,
        &mut InputSide::none(),
        bytes.as_slice(),
        evidence.as_bytes(),
    )
    .unwrap();
    assert_eq!(compared, inputs.len());
    let replayed = crate::runtime::regional_key_rename_log(&fresh);
    assert_eq!(replayed.0, &changes[..]);

    // The same run with another code on the ADS-B reports makes no change, and the check
    // names the record where the evidence first differs.
    let other = key_change_inputs(&sites, 20, 0o4321);
    let mut session =
        LoggedSession::new(radar_runtime_two_sites(), Vec::new(), 10_000, 1 << 26).unwrap();
    for input in &other {
        session.apply(input).unwrap();
    }
    assert!(crate::runtime::regional_key_rename_log(&session.runtime)
        .0
        .is_empty());
    let other_bytes = session.into_log().into_inner();
    let mut fresh = radar_runtime_two_sites();
    let error = crate::input_log_file::replay_check(
        &mut fresh,
        &mut InputSide::none(),
        other_bytes.as_slice(),
        evidence.as_bytes(),
    )
    .unwrap_err();
    assert!(error.contains("differs"), "{error}");
}

// The runtime's drill reaches the fusion, and a runtime with no radar takes it without effect.
// REQ: OA-DSP-146
#[test]
fn the_runtimes_fusion_drill_sets_the_fusions_rate() {
    let mut with = runtime(Some(false));
    assert_eq!(radar_drill(&with), Some(0));
    crate::runtime::regional_inject_fusion_drill(&mut with, 7);
    assert_eq!(radar_drill(&with), Some(7));
    crate::runtime::regional_inject_fusion_drill(&mut with, 0);
    assert_eq!(radar_drill(&with), Some(0));
    let mut without = runtime(None);
    crate::runtime::regional_inject_fusion_drill(&mut without, 7);
    assert_eq!(radar_drill(&without), None);
}

fn radar_drill(runtime: &RegionalRuntime) -> Option<u32> {
    crate::runtime::regional_radar_drill(runtime)
}

/// Twenty seconds of the key-change aircraft seen by the two radars alone (no ADS-B), with a
/// flight with no address and no assigned code, UAL12, active from the first second. After the
/// frame of `tag_after` s the controller tags the radar track with the flight. Returns, per
/// second after the first radar track is held, whether the plan join reaches the track (the
/// predicate conflict alert reads), and the track's key.
fn radar_only_run(tag_after: i64) -> (Vec<bool>, u32, Result<(), String>) {
    use crate::runtime::{regional_offer_radar, regional_plan_joined, regional_step};
    use crate::track_control::{TrackCommand, TrackOp};
    let sites = two_sites();
    let mut runtime = radar_runtime_two_sites();
    let dir = std::env::temp_dir().join(format!("oa-radar-tag-{}-{tag_after}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    crate::runtime::regional_set_entry_audit(
        &mut runtime,
        crate::alert_control::AlertControlAudit {
            audit_log: dir.join("entry-audit.log"),
            checkpoint: oa_audit_core::genesis(),
            registry: crate::entry_audit::local_unit_registry().unwrap(),
        },
    );
    let (mut joined, mut key, mut entry) = (Vec::new(), 0u32, Ok(()));
    for input in key_change_inputs(&sites, 999, 0o1234)
        .into_iter()
        .take_while(
            |input| !matches!(input, LogInput::Step { batch, .. } if batch.receipt_ns > 20 * S),
        )
    {
        match input {
            LogInput::Radar(rows) => regional_offer_radar(&mut runtime, &rows).unwrap(),
            LogInput::Step { mut batch, .. } => {
                let second = batch.receipt_ns / S;
                if second == 1 {
                    for (n, body) in [
                        "FLIGHT\tPLAN\tPLAN00000001\t2",
                        "FLIGHT\tIDENTITY_PARTIAL\tUAL12\t-\t-",
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let line = format!(
                            "v1\t{t}\t{t}\t{}\tFLIGHT\t{:032X}\t000000\tZAU1\t{body}",
                            n + 1,
                            1u128,
                            t = batch.receipt_ns
                        );
                        batch.events.push(crate::parse_event_line(&line).unwrap());
                    }
                }
                let frame = regional_step(&mut runtime, &batch).unwrap();
                let _ = frame;
                if let Some(live) = crate::runtime::regional_radar_keys(&runtime)
                    .first()
                    .copied()
                {
                    key = live;
                    joined.push(regional_plan_joined(&runtime, key));
                }
                if second == tag_after && key != 0 {
                    entry = crate::runtime::regional_track_entry(
                        &mut runtime,
                        &TrackCommand {
                            principal: 1,
                            time_ns: batch.receipt_ns + 1,
                            op: TrackOp::Tag {
                                callsign: *b"UAL12\0\0\0",
                                key,
                            },
                            address: key,
                            gufi: 0,
                        },
                    )
                    .map(|_| ())
                    .map_err(|refusal| refusal.reason);
                    // The flight is not moved to another target: the refusal names this one.
                    let again = crate::runtime::regional_track_entry(
                        &mut runtime,
                        &TrackCommand {
                            principal: 1,
                            time_ns: batch.receipt_ns + 2,
                            op: TrackOp::Tag {
                                callsign: *b"UAL12\0\0\0",
                                key: key + 1,
                            },
                            address: key + 1,
                            gufi: 0,
                        },
                    )
                    .unwrap_err();
                    assert_eq!(
                        again.reason,
                        format!("{} {key:08X}", crate::track_control::TAG_ELSEWHERE)
                    );
                }
            }
            _ => {}
        }
    }
    (joined, key, entry)
}

// A radar-only track under radar fusion has no plan join: no address names it and no code is
// assigned. The conflict alert's plan predicate reads false before the controller tags it with
// the flight and true after, and the tag is the only thing that changed (OA-TRK-455).
// REQ: OA-TRK-455
#[test]
fn a_tag_gives_a_radar_only_track_its_flight_and_the_conflict_alert_reads_the_plan_after_it() {
    let (untagged, key, none) = radar_only_run(0);
    assert!(key >= oa_track_core::RADAR_KEY_BASE, "{key:#x}");
    assert_eq!(none, Ok(()));
    assert!(untagged.len() > 5 && untagged.iter().all(|joined| !joined));
    let (tagged, same, entry) = radar_only_run(12);
    assert_eq!(key, same);
    assert_eq!(entry, Ok(()), "{entry:?}");
    // The track is held from the 11th second; the tag is entered after the 12th frame.
    assert_eq!(tagged.len(), untagged.len());
    assert!(tagged[..2].iter().all(|joined| !joined), "{tagged:?}");
    assert!(tagged[2..].iter().all(|joined| *joined), "{tagged:?}");
}

/// A north marker of the one radar of [`sites`] (SAC 1, SIC 0), received at `second`.
fn marker_row(second: i64) -> RadarRow {
    use oa_asterix::{encode_block, ms_to_time128, Block, SourceId};
    let record = oa_asterix::cat034::Cat034 {
        source: SourceId { sac: 1, sic: 0 },
        message_type: oa_asterix::cat034::NORTH_MARKER,
        time_of_day: Some(ms_to_time128(u32::try_from(second * 1000).unwrap())),
        ..Default::default()
    };
    RadarRow {
        receipt_ns: second * S,
        sac: 1,
        sic: 0,
        block: encode_block(&Block::Cat034(vec![record])).unwrap(),
    }
}

/// The text of the radar's feed status in the session's last frame, if it stands.
fn radar_status(runtime: &RegionalRuntime) -> Option<String> {
    use oa_display_interface::STATUS_FEED;
    let frame = runtime.presentation_frame()?;
    frame
        .statuses
        .iter()
        .find(|s| s.kind == STATUS_FEED && s.subject == 5)
        .map(|s| s.text.as_str().to_owned())
}

/// A radar of a 5 s scan sends a north marker each second to 6 s, none from 7 s to 29 s, and each
/// second again from 30 s, to a session that is given only its rows (no host bookkeeping).
/// Returns each second's status of the radar and the log the run wrote.
fn marker_run(inputs: &[LogInput]) -> (Vec<Option<String>>, Vec<u8>) {
    let mut live = LoggedSession::new(runtime(Some(false)), Vec::new(), 1_000, 1 << 24).unwrap();
    let mut seen = Vec::new();
    for input in inputs {
        live.apply(input).unwrap();
        if matches!(input, LogInput::Step { .. }) {
            seen.push(radar_status(&live.runtime));
        }
    }
    (seen, live.into_log().into_inner())
}

fn marker_inputs(noted: bool) -> Vec<LogInput> {
    let mut inputs = vec![LogInput::RadarSetup {
        sha256: SHA,
        options: RadarFusionOptions::new(false),
    }];
    for second in 1..=36 {
        if noted && (second <= 6 || second >= 30) {
            inputs.push(LogInput::Radar(vec![marker_row(second)]));
        }
        inputs.push(step(second));
    }
    inputs
}

// A radar's loss is the session's to see from the rows it is given: a recording whose radar
// stops its north markers shows the radar lost once more than three of its scans have passed,
// and shows it back when they resume; and a run rebuilt from the input log alone shows the same
// statuses, frame for frame (JO 7110.65 13-1-16).
// REQ: OA-DIF-037, OA-DIF-040
#[test]
fn a_radar_whose_markers_stop_is_lost_from_the_rows_and_a_replay_shows_the_same() {
    use crate::input_log::{apply_with, StreamReader};
    let (seen, bytes) = marker_run(&marker_inputs(true));
    // The latest marker is 6 s: at 22 s the radar is 16 s silent, over three 5 s scans.
    let lost: Vec<usize> = seen
        .iter()
        .enumerate()
        .filter(|(_, status)| status.is_some())
        .map(|(second, _)| second + 1)
        .collect();
    assert_eq!(lost, (22..=29).collect::<Vec<_>>());
    assert_eq!(
        seen[28].as_deref(),
        Some("FEED A LOST - REPORT TO TECHNICIAN, AGE 23.0S")
    );
    assert!(seen[29].is_none(), "the markers resume at 30 s");
    // With the noting taken out (no marker rows reach the session) nothing of it is ever lost.
    let (silent, _) = marker_run(&marker_inputs(false));
    assert!(silent.iter().all(Option::is_none));

    // The log alone gives the same statuses, second by second.
    let mut fresh = runtime(Some(false));
    let adaptation = crate::runtime::regional_adaptation_sha256(&fresh);
    let mut reader = StreamReader::new(&bytes[..], &adaptation).unwrap();
    let mut side = InputSide::none();
    let mut replayed = Vec::new();
    while let Some((_, input)) = reader.next_record().unwrap() {
        apply_with(&mut fresh, &mut side, &input);
        if matches!(input, LogInput::Step { .. }) {
            replayed.push(radar_status(&fresh));
        }
    }
    assert_eq!(replayed, seen);
}

/// The inputs of a run in which every plot reaches the session 1 to 3 s after its time and every
/// ADS-B report 2 s after its own, so the fusion takes them all into seconds it has processed.
fn late_inputs(sites: &RadarSites) -> Vec<LogInput> {
    let mut held: Vec<(i64, RadarRow)> = Vec::new();
    for tenth in (10..=400_i64).step_by(25) {
        for site in 0..2 {
            let t = tenth + i64::from(site == 1) * 7;
            let at = t / 10 + 1 + t % 3;
            let mut row = plot_row(sites, usize::from(site == 1), t * 100_000_000);
            row.receipt_ns = at * S;
            held.push((at, row));
        }
    }
    let mut inputs = key_change_inputs(sites, 3, 0o1234);
    inputs.retain(|input| !matches!(input, LogInput::Radar(_)));
    for input in &mut inputs {
        if let LogInput::Step { batch, .. } = input {
            for event in &mut batch.events {
                let sent = batch.receipt_ns - 2 * S;
                event.source_ns = sent;
                let (lat, lon) = aircraft_at(sent as f64 / 1e9);
                if let EventKind::Position {
                    latitude_e7,
                    longitude_e7,
                    ..
                } = &mut event.kind
                {
                    *latitude_e7 = (lat * 1e7).round() as i32;
                    *longitude_e7 = (lon * 1e7).round() as i32;
                }
            }
        }
    }
    let mut with_rows = Vec::new();
    for input in inputs {
        if let LogInput::Step { batch, .. } = &input {
            let second = batch.receipt_ns / S;
            let rows: Vec<RadarRow> = held
                .iter()
                .filter(|(at, _)| *at == second)
                .map(|(_, row)| row.clone())
                .collect();
            if !rows.is_empty() {
                with_rows.push(LogInput::Radar(rows));
            }
        }
        with_rows.push(input);
    }
    with_rows
}

// A run whose radar plots and ADS-B reports arrive late is rebuilt from its log alone: the same
// evidence, frame digests and all, for every input.
// REQ: OA-REG-098
#[test]
fn a_run_with_late_plots_and_reports_replays_from_its_log() {
    let sites = two_sites();
    // As the session runs, and with a work limit that makes processed seconds wait.
    for limit in [None, Some(1)] {
        late_replay(&sites, limit);
    }
}

fn late_replay(sites: &RadarSites, limit: Option<u64>) {
    let runtime = || {
        let mut runtime = radar_runtime_two_sites();
        if let Some(max) = limit {
            crate::runtime::regional_late_work_max(&mut runtime, max);
        }
        runtime
    };
    let mut live = LoggedSession::new(runtime(), Vec::new(), 10_000, 1 << 26).unwrap();
    let evidence: Vec<Evidence> = late_inputs(sites)
        .iter()
        .map(|input| live.apply(input).unwrap().evidence)
        .collect();
    let stats = crate::runtime::regional_fusion_stats(&live.runtime).unwrap();
    assert!(
        stats.plots_reopened > 10 && stats.adsb_reopened > 10 && stats.plots_applied > 10,
        "{stats:?}"
    );
    assert_eq!(stats.late_work_waits > 0, limit.is_some(), "{stats:?}");
    let bytes = live.into_log().into_inner();
    let mut fresh = runtime();
    let replayed = replay_log_with(&mut fresh, &mut InputSide::none(), &bytes).unwrap();
    assert_eq!(replayed, evidence);
}

/// A runtime over the two radars with `--primary-paths` as given.
fn primary_runtime(primary_paths: bool) -> RegionalRuntime {
    let mut runtime = runtime(None);
    let options = RadarFusionOptions::new(false).with_primary_paths(primary_paths);
    regional_attach_radar(&mut runtime, &two_sites(), SHA, options).unwrap();
    runtime
}

/// Where radar A of the site table sees, at second `t`, an aircraft flying east at 100 m/s some
/// 30 km north of it: a primary return only, with no address, code or height.
fn primary_polar(t: i64) -> (u16, u16) {
    let (x, y) = (-10_000.0 + 100.0 * t as f64, 30_000.0_f64);
    let range = x.hypot(y) / crate::radar_input::CAT048_RANGE_QUANTUM_M;
    let turns = x.atan2(y).to_degrees().rem_euclid(360.0) / 360.0;
    (range.round() as u16, (turns * 65_536.0).round() as u16)
}

/// Sixty seconds of that aircraft, a plot every five.
fn primary_inputs(primary_paths: bool) -> Vec<LogInput> {
    use oa_asterix::cat048::{Cat048, Polar, Trd048};
    let sites = two_sites();
    let (sac, sic) = (sites.rows()[0].sac, sites.rows()[0].sic);
    let mut inputs = vec![LogInput::RadarSetup {
        sha256: SHA,
        options: RadarFusionOptions::new(false).with_primary_paths(primary_paths),
    }];
    for second in 1..=60_i64 {
        if (second - 1) % 5 == 0 {
            let (rho, theta) = primary_polar(second);
            let ms = u32::try_from(second * 1000).unwrap();
            let record = Cat048 {
                source: oa_asterix::SourceId { sac, sic },
                time_of_day: Some(oa_asterix::ms_to_time128(ms)),
                descriptor: Some(Trd048 {
                    typ: 1,
                    simulated: true,
                    ..Trd048::default()
                }),
                polar: Some(Polar { rho, theta }),
                ..Cat048::default()
            };
            let block = oa_asterix::encode_block(&oa_asterix::Block::Cat048(vec![record])).unwrap();
            inputs.push(LogInput::Radar(vec![RadarRow {
                receipt_ns: second * S,
                sac,
                sic,
                block,
            }]));
        }
        inputs.push(step(second));
    }
    inputs
}

/// Applies `inputs` to `session`, the evidence line of each, numbered from `from`.
fn apply_all(
    session: &mut LoggedSession<Vec<u8>>,
    inputs: &[LogInput],
    from: usize,
) -> Vec<String> {
    let lines = inputs.iter().enumerate().map(|(i, input)| {
        format!(
            "{}\t{}",
            from + i,
            session.apply(input).unwrap().evidence.line()
        )
    });
    lines.collect()
}

fn begun(runtime: &RegionalRuntime) -> Vec<crate::primary_paths::BegunTarget> {
    let (targets, lost) = crate::runtime::regional_primary_targets(runtime).unwrap();
    assert_eq!(lost, 0);
    targets.begun().copied().collect()
}

// An aircraft with no transponder begins one target in a session, at the plot where the paths
// alone begin it; a replay of the log, and a standby that takes over in the middle of the flight,
// begin it at the same plot with the same id; and without the option the frames are the same and
// nothing is kept.
// REQ: OA-TRK-492, OA-REG-098
#[test]
fn a_primary_only_aircraft_begins_one_target_live_replayed_and_taken_over() {
    // Its sessions are more than a test thread's 2 MiB hold in a debug build.
    let thread = std::thread::Builder::new().stack_size(8 << 20);
    let run = thread.spawn(one_primary_target_three_ways).unwrap();
    run.join().unwrap();
}

fn one_primary_target_three_ways() {
    use oa_track::primary::{PrimaryPaths, PrimaryPlot, PATHS_MAX, PLOTS_MAX};
    let inputs = primary_inputs(true);
    let mut live = LoggedSession::new(primary_runtime(true), Vec::new(), 10_000, 1 << 26).unwrap();
    let lines = apply_all(&mut live, &inputs, 0);
    let targets = begun(&live.runtime);
    assert_eq!(targets.len(), 1, "{targets:?}");

    let mut alone = PrimaryPaths::new(&[5 * S, 5 * S], PATHS_MAX, PLOTS_MAX);
    let first = (0..12).find_map(|k| {
        let (rho, theta) = primary_polar(1 + 5 * k);
        let plot = PrimaryPlot {
            t_ns: (1 + 5 * k) * S,
            range_m: f64::from(rho) * crate::radar_input::CAT048_RANGE_QUANTUM_M,
            az_deg: f64::from(theta) * 360.0 / 65_536.0,
        };
        let outcome = alone.offer(0, &[plot])[0];
        outcome.begun.map(|_| (outcome.path, plot.t_ns))
    });
    assert_eq!(first, Some((targets[0].path, targets[0].t_ns)));

    // The replay of the log.
    let bytes = live.into_log().into_inner();
    let evidence = lines.join("\n") + "\n";
    let mut fresh = primary_runtime(true);
    crate::input_log_file::replay_check(
        &mut fresh,
        &mut InputSide::none(),
        bytes.as_slice(),
        evidence.as_bytes(),
    )
    .unwrap();
    assert_eq!(begun(&fresh), targets);

    // A standby that has the first half of the log and then takes the rest of the inputs.
    let half = inputs.len() / 2;
    let mut before =
        LoggedSession::new(primary_runtime(true), Vec::new(), 10_000, 1 << 26).unwrap();
    apply_all(&mut before, &inputs[..half], 0);
    assert!(begun(&before.runtime).is_empty());
    let first_half = before.into_log().into_inner();
    let mut standby = primary_runtime(true);
    crate::input_log_file::replay_check(
        &mut standby,
        &mut InputSide::none(),
        first_half.as_slice(),
        (lines[..half].join("\n") + "\n").as_bytes(),
    )
    .unwrap();
    let mut taken_over = LoggedSession::new(standby, Vec::new(), 10_000, 1 << 26).unwrap();
    let after = apply_all(&mut taken_over, &inputs[half..], half);
    assert_eq!(after, lines[half..]);
    assert_eq!(begun(&taken_over.runtime), targets);

    // Without the option: nothing kept, and every record after the setup says the same.
    let mut off = LoggedSession::new(primary_runtime(false), Vec::new(), 10_000, 1 << 26).unwrap();
    let plain = apply_all(&mut off, &primary_inputs(false), 0);
    assert!(crate::runtime::regional_primary_targets(&off.runtime).is_none());
    assert_eq!(plain[1..], lines[1..]);
}
