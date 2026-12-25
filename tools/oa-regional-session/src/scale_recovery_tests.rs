#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::scale_load::LoadSpec;

fn report(records: u64, answer: &str, matched: bool) -> RecoveryReport {
    RecoveryReport {
        variant: "conus",
        aircraft: 500,
        session_seconds: 60,
        recorded: Recorded {
            records,
            log_bytes: 1_234_567,
            live_ns: 3_500_000_000,
            tracker: TrackerState {
                bytes: 45_678,
                encode_ns: 12_345_678,
                decode_ns: 900_000,
                same: true,
            },
            presentation: PartState {
                bytes: 9_876,
                encode_ns: 2_000_000,
                decode_ns: 3_004_000,
                same: true,
            },
            alerts: AlertNets {
                bytes: [1_200, 340, 5_600, 14, 24, 40, 1, 900, 1, 77, 33],
                encode_ns: 2_000_000,
                decode_ns: 3_500_000,
                same: true,
            },
            flights: PartState {
                bytes: 6_789,
                encode_ns: 2_000_000,
                decode_ns: 40_100_000,
                same: true,
            },
            rest: PartState {
                bytes: 321,
                encode_ns: 1_000_000,
                decode_ns: 2_000_000,
                same: true,
            },
        },
        replay_wall_ns: 2_500_000_000,
        fresh_process: true,
        child: ChildReport {
            setup_ns: 200_000_000,
            replay_ns: 2_100_000_000,
            answer: answer.to_owned(),
            matched,
        },
        first_frame_ns: Some(210_000_000),
        first_frame_note: "record 0, runtime setup included".to_owned(),
    }
}

fn config(aircraft: usize, warmup_s: u32, seconds: u32) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 7,
            aircraft,
            variant: LoadVariant::Conus,
        },
        seconds,
        warmup_s,
        render: false,
        msaw: false,
        ca_reference: false,
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-recovery-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

// Derivation: 60 session seconds in 2.5 s of wall time is 60 / 2.5 = 24 session seconds per wall
// second, 24,000 thousandths; in 0.75 s it is 80. Times print truncated to milliseconds.
// REQ: OA-REG-079
#[test]
fn the_speed_and_the_times_are_exact() {
    assert_eq!(speed_milli(60, 2_500_000_000), Some(24_000));
    assert_eq!(speed_milli(60, 750_000_000), Some(80_000));
    assert_eq!(speed_milli(1, 3_000_000_000), Some(333));
    assert_eq!(speed_milli(60, 0), None);
    assert_eq!(speed_milli(0, 5), Some(0));
    assert_eq!(seconds_text(0), "0.000");
    assert_eq!(seconds_text(999_999_999), "0.999");
    assert_eq!(seconds_text(1_000_000_000), "1.000");
    assert_eq!(seconds_text(1_234_567_890), "1.234");
    assert_eq!(report(60, "", true).speed_milli(), Some(24_000));
}

// REQ: OA-REG-079, OA-REG-150, OA-REG-152, OA-REG-153, OA-REG-154
#[test]
fn the_report_text_carries_every_measure() {
    let ok = report(63, "replay matches live evidence: 63 records", true);
    assert_eq!(
        ok.text(),
        "recovery\tvariant conus\taircraft 500\tsession_seconds 60\n\
         records\t63\nlog_bytes\t1234567\nlive_wall_s\t3.500\n\
         replay_wall_s\t2.500\t(fresh process, start to exit)\n\
         replay_setup_s\t0.200\nreplay_run_s\t2.100\n\
         replay_speed_session_s_per_wall_s\t24.000\n\
         first_frame_s\t0.210 s (record 0, runtime setup included)\n\
         tracker_state_bytes\t45678\ntracker_encode_ms\t12.345\ntracker_decode_ms\t0.900\n\
         presentation_state_bytes\t9876\npresentation_encode_ms\t2.000\n\
         presentation_decode_ms\t3.004\n\
         flight_state_bytes\t6789\nflight_state_ms\tencode 2.000\tdecode 40.100\n\
         rest_state_bytes\t321\nrest_state_ms\tencode 1.000\tdecode 2.000\n\
         conflict_alert_state_bytes\t1200\nnet_state_table_state_bytes\t340\n\
         inhibit_table_state_bytes\t5600\nended_controls_state_bytes\t14\n\
         emergency_marks_state_bytes\t24\nlevel_bust_state_bytes\t40\n\
         route_conformance_state_bytes\t1\nterrain_warning_state_bytes\t900\n\
         final_monitor_state_bytes\t1\nmode_c_intruder_state_bytes\t77\n\
         wake_cues_state_bytes\t33\nalert_state_ms\tencode 2.000\tdecode 3.500\n\
         result\tmatch: every evidence line, frame digests included, equals the live run\treplay matches live evidence: 63 records"
    );
    let mut none = report(63, "", false);
    none.fresh_process = false;
    none.replay_wall_ns = 0;
    none.first_frame_ns = None;
    none.first_frame_note = "the log holds no published frame".to_owned();
    let text = none.text();
    assert!(
        text.contains("\nreplay_wall_s\t0.000\t(same process, new runtime, file read from disk)\n")
    );
    assert!(text.contains("\nreplay_speed_session_s_per_wall_s\tunknown (the replay took 0 ns)\n"));
    assert!(text.contains("\nfirst_frame_s\tunknown (the log holds no published frame)\n"));
    assert!(text.contains("\nresult\tMISMATCH\t"));
}

// Derivation: the run is a match only when the replay says so and counts the records the live
// run wrote (63); a replay that matched fewer, or says it differs, exits 1.
// REQ: OA-REG-079, OA-REG-150, OA-REG-152, OA-REG-153, OA-REG-154
#[test]
fn a_mismatch_exits_nonzero() {
    let same = "replay matches live evidence: 63 records";
    assert_eq!(report(63, same, true).exit_code(), 0);
    assert_eq!(report(64, same, true).exit_code(), 1);
    assert_eq!(report(62, same, true).exit_code(), 1);
    assert_eq!(report(63, same, false).exit_code(), 1);
    assert_eq!(report(63, "record 4 differs", false).exit_code(), 1);
    assert!(!report(63, "record 4 differs", true).matches());
    // A tracker read back that writes other bytes is no match, whatever the replay says.
    let mut other = report(63, same, true);
    other.recorded.tracker.same = false;
    assert_eq!(other.exit_code(), 1);
    assert!(other.text().contains("\nresult\tMISMATCH\t"));
    // The same of the presentation read back.
    let mut other = report(63, same, true);
    other.recorded.presentation.same = false;
    assert_eq!(other.exit_code(), 1);
    let mut other = report(63, same, true);
    other.recorded.alerts.same = false;
    assert_eq!(other.exit_code(), 1);
    // So is flight data read back that writes other bytes.
    let mut flights = report(63, same, true);
    flights.recorded.flights.same = false;
    assert_eq!(flights.exit_code(), 1);
}

// Every part is written and read back as the same bytes, with and without terrain warning.
// REQ: OA-REG-153
#[test]
fn every_part_of_a_session_reads_back_as_the_same_bytes() {
    let new = |msaw| new_runtime(centre_for(LoadVariant::Conus), profile_for(false), msaw).unwrap();
    let with_msaw = alert_nets(&new(true), &mut new(true)).unwrap();
    assert!(with_msaw.same);
    let mut runtime = new(false);
    let nets = alert_nets(&runtime, &mut new(false)).unwrap();
    assert!(nets.same && nets.bytes.iter().all(|&bytes| bytes > 0));
    // Part 7 holds more than the word that terrain warning is off.
    assert!(with_msaw.bytes[7] > nets.bytes[7]);
    // With route conformance its part holds more than the word that it is off.
    let setup = crate::route_conform::RouteConformSetup {
        limit_mm: 1_000_000,
        raise_after: 2,
        clear_after: 2,
        gap_s: 600,
        work_cap: u16::MAX,
    };
    crate::surveillance::surveillance_enable_route_conform(&mut runtime.surveillance, setup)
        .unwrap();
    let mut into = new(false);
    crate::surveillance::surveillance_enable_route_conform(&mut into.surveillance, setup).unwrap();
    let with_route = alert_nets(&runtime, &mut into).unwrap();
    assert!(with_route.same && with_route.bytes[6] > nets.bytes[6]);
}

// REQ: OA-REG-079
#[test]
fn a_child_line_round_trips_and_a_missing_one_is_refused_with_its_reason() {
    let child = ChildReport {
        setup_ns: 12,
        replay_ns: 34,
        answer: "record 3 (frame 4) differs\n  live:   a\tb".to_owned(),
        matched: false,
    };
    let line = child_line(&child);
    assert_eq!(line.lines().count(), 1);
    let back = parse_child_line(&format!("machine: x\n{line}\n")).unwrap();
    assert_eq!(
        back,
        ChildReport {
            answer: "record 3 (frame 4) differs   live:   a b".to_owned(),
            ..child
        }
    );
    assert_eq!(
        parse_child_line("machine: x\n"),
        Err("the replay process printed no result".to_owned())
    );
    assert_eq!(
        parse_child_line("recovery-replay\t1\tx\t1\tok"),
        Err("replay result has no replay time".to_owned())
    );
}

// Derivation: a log of a 40-byte header and two records, the first with a 3-byte body and the
// second with none, has 40 + 13 + 3 + 64 = 120 bytes up to the first record and 120 + 13 + 64 =
// 197 to the second. The record's length is the little-endian u32 at bytes 9 to 13 of its head.
// REQ: OA-REG-079
#[test]
fn a_prefix_ends_exactly_after_the_named_record() {
    let mut log = vec![7u8; 40];
    log.extend([0u8; 9]);
    log.extend(3u32.to_le_bytes());
    log.extend([1u8; 3 + 64]);
    log.extend([0u8; 9]);
    log.extend(0u32.to_le_bytes());
    log.extend([2u8; 64]);
    assert_eq!(log.len(), 197);
    for (last, bytes) in [(0u64, 120usize), (1, 197)] {
        let mut out = Vec::new();
        assert_eq!(
            copy_prefix(&mut log.as_slice(), &mut out, last),
            Ok(bytes as u64)
        );
        assert_eq!(out, log[..bytes]);
    }
    let mut out = Vec::new();
    let error = copy_prefix(&mut log.as_slice(), &mut out, 2).unwrap_err();
    assert!(error.starts_with("log ends inside a record"), "{error}");
    let error = copy_prefix(&mut log[..196].as_ref(), &mut Vec::new(), 1).unwrap_err();
    assert!(error.starts_with("log ends inside a record"), "{error}");
}

// REQ: OA-REG-079
#[test]
fn the_first_frame_is_the_first_evidence_line_that_is_one() {
    let lines = "0\tno-frame\n1\trefused\tframe\n2\tframe\t1\taa\n3\tframe\t2\tbb\n";
    assert_eq!(first_frame_index(lines), Some(2));
    assert_eq!(first_frame_index("0\tframe\t1\n"), Some(0));
    assert_eq!(first_frame_index("0\tno-frame\n1\tdone\tframe\n"), None);
    assert_eq!(first_frame_index(""), None);
}

// Derivation: 30 aircraft for 2 s of warm-up and 3 s measured is 5 receipt cutoffs, so the log
// holds 5 records. The replay builds the same runtime in a new one and every evidence line
// equals the live run's, so the report matches and exits 0; a log record dropped from the
// evidence file makes the replay say where it differs, and the child reports no match.
// REQ: OA-REG-079, OA-REG-150, OA-REG-153
#[test]
fn a_logged_scale_load_replays_to_its_own_evidence_and_a_changed_line_is_found() {
    let dir = scratch("end-to-end");
    let mut spawn = |log: &Path| {
        let before = Instant::now();
        let child = replay_child(LoadVariant::Conus, log);
        Ok((child, elapsed_ns(before)))
    };
    let report = measure(&config(30, 2, 3), &dir, false, &mut spawn).unwrap();
    assert_eq!(report.recorded.records, 5);
    assert_eq!(report.session_seconds, 5);
    assert_eq!(
        report.child.answer,
        "replay matches live evidence: 5 records"
    );
    assert!(report.matches());
    assert_eq!(report.exit_code(), 0);
    // The tracker of the run was written and read back: more bytes than 30 aircraft need empty.
    assert!(report.recorded.tracker.same);
    assert!(report.recorded.tracker.bytes > 30 * 72);
    // So was its presentation: more bytes than the header of its last frame.
    assert!(report.recorded.presentation.same);
    assert!(report.recorded.presentation.bytes > 128);
    assert!(report.recorded.flights.same);
    assert!(report.recorded.flights.bytes > 0);
    assert!(report.recorded.rest.same);
    assert!(report.recorded.rest.bytes > 0);
    assert!(report.recorded.log_bytes > 5 * (13 + 64) + 40);
    assert!(
        report.first_frame_ns.is_some(),
        "{}",
        report.first_frame_note
    );

    let log = dir.join("session.oalog");
    let evidence = evidence_path(&log);
    let (mut file, _) = oa_sealed::open_regular(&evidence).unwrap();
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    drop(file);
    let changed = text.replacen("frame\t3\t", "frame\t9\t", 1);
    assert_ne!(changed, text);
    std::fs::File::create(&evidence)
        .unwrap()
        .write_all(changed.as_bytes())
        .unwrap();
    let child = replay_child(LoadVariant::Conus, &log);
    assert!(!child.matched);
    assert!(
        child.answer.starts_with("record 2 (frame 9) differs"),
        "{}",
        child.answer
    );
    let _ = std::fs::remove_dir_all(&dir);
}
