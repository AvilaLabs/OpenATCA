//! The input log written through the CLI session path to a file, replayed from disk: identical
//! evidence, and a check that names the first differing frame.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, RecordedHourWindow,
    RegionalCliProfile, RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use std::path::PathBuf;

const SECOND: i64 = 1_000_000_000;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-input-log-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(profile: RegionalCliProfile) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    }
}

fn run_logged(bytes: &[u8], dir: &std::path::Path, profile: RegionalCliProfile) -> PathBuf {
    run_logged_with(bytes, dir, profile, &MsawSource::Disabled)
}

fn run_logged_with(
    bytes: &[u8],
    dir: &std::path::Path,
    profile: RegionalCliProfile,
    safety: &MsawSource,
) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes,
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        safety,
        None,
        options(profile),
        None,
    )
    .expect("logged session runs");
    log
}

fn synthetic_rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    // The input stops for 70 s after the third second, and no feed is said to be down.
    for second in 1..=6_i64 {
        let t = (second + if second > 3 { 70 } else { 0 }) * SECOND;
        let lon = -869_990_000 + second * 12_000;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{second}\tSURVEILLANCE\t{:032X}\tABC101\tZAU1\tPOS\t410000000\t{lon}\t10000\t100000\t0\t0\tCALLSIGN\tABC101\n",
            1
        ));
    }
    // A row that does not parse is set aside, and the set-aside is logged too.
    text.push_str("v1\t77000000000\t77000000000\t99\tNOPE\tx\tx\tx\tx\n");
    text
}

// REQ: OA-REG-077
#[test]
fn a_cli_session_log_replays_from_the_file_with_identical_evidence() {
    let dir = temp("synthetic");
    let log = run_logged(
        synthetic_rows().as_bytes(),
        &dir,
        RegionalCliProfile::Default,
    );
    let evidence = evidence_path(&log);
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(RegionalCliProfile::Default),
        Some(&evidence),
    )
    .expect("replay from disk matches the live evidence");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let lines = std::fs::read_to_string(&evidence).unwrap();
    assert!(lines.lines().any(|line| line.contains("\tframe\t6\t")));
    assert!(lines.lines().any(|line| line.contains("row set aside")));

    // Alter one frame digest in the live evidence: the check names that record and frame.
    let altered = lines.replacen("\tframe\t3\t", "\tframe\t3\t00", 1);
    std::fs::write(dir.join("altered.evidence"), altered).unwrap();
    let error = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(RegionalCliProfile::Default),
        Some(&dir.join("altered.evidence")),
    )
    .unwrap_err();
    assert!(error.contains("(frame 3) differs"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-077
#[test]
fn the_committed_real_excerpt_through_the_cli_replays_from_its_file() {
    use oa_regional_session::recordings_cli::convert_recorded_hour_window_scoped;
    use oa_regional_session::recordings_reader::{RecordingInput, RecordingSource};
    const FROM_NS: i64 = 1_794_690_000 * SECOND;
    let dir = temp("excerpt");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    let sfdps = dir.join("status.oaf");
    let mut status = vec![0; oa_feed::HEADER_LEN + oa_feed::TRAILER_LEN + 16];
    let len = oa_feed::encode_frame(
        &mut status,
        oa_feed::Kind::Status as u8,
        0,
        0,
        FROM_NS,
        FROM_NS / 1_000_000,
        b"synthetic status",
    )
    .unwrap();
    status.truncate(len);
    std::fs::write(&sfdps, status).unwrap();
    let converted = convert_recorded_hour_window_scoped(
        &[
            RecordingInput {
                source: RecordingSource::Adsb,
                path,
            },
            RecordingInput {
                source: RecordingSource::Sfdps,
                path: sfdps,
            },
        ],
        *b"ZAU1",
        (FROM_NS, FROM_NS + 20 * SECOND),
        None,
    )
    .expect("the committed excerpt converts");
    let profile = RegionalCliProfile::RecordedHourRendered;
    let window = RecordedHourWindow::new(FROM_NS, FROM_NS + 20 * SECOND).unwrap();
    let hour = RegionalSessionOptions {
        profile,
        recorded_hour: Some(window),
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    };
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: converted.normalized_tsv.as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        hour,
        None,
    )
    .expect("the excerpt runs through the CLI with its log");
    let evidence = evidence_path(&log);
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        hour,
        Some(&evidence),
    )
    .expect("the excerpt replays identically from its file");
    let frames = std::fs::read_to_string(&evidence)
        .unwrap()
        .lines()
        .filter(|line| line.contains("\tframe\t"))
        .count();
    assert!(frames >= 15, "{frames} frames; {report}");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-077
#[test]
fn the_whole_five_minute_excerpt_through_the_cli_replays_from_its_file() {
    use oa_regional_session::recordings_cli::convert_recorded_hour_window_scoped;
    use oa_regional_session::recordings_reader::{RecordingInput, RecordingSource};
    const FROM_NS: i64 = 1_794_690_000 * SECOND;
    let dir = temp("excerpt-300");
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    let sfdps = dir.join("status.oaf");
    let mut status = vec![0; oa_feed::HEADER_LEN + oa_feed::TRAILER_LEN + 16];
    let len = oa_feed::encode_frame(
        &mut status,
        oa_feed::Kind::Status as u8,
        0,
        0,
        FROM_NS,
        FROM_NS / 1_000_000,
        b"synthetic status",
    )
    .unwrap();
    status.truncate(len);
    std::fs::write(&sfdps, status).unwrap();
    let converted = convert_recorded_hour_window_scoped(
        &[
            RecordingInput {
                source: RecordingSource::Adsb,
                path,
            },
            RecordingInput {
                source: RecordingSource::Sfdps,
                path: sfdps,
            },
        ],
        *b"ZAU1",
        (FROM_NS, FROM_NS + 300 * SECOND),
        None,
    )
    .expect("the committed excerpt converts");
    let profile = RegionalCliProfile::RecordedHourRendered;
    let window = RecordedHourWindow::new(FROM_NS, FROM_NS + 300 * SECOND).unwrap();
    let hour = RegionalSessionOptions {
        profile,
        recorded_hour: Some(window),
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    };
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: converted.normalized_tsv.as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        hour,
        None,
    )
    .expect("the excerpt runs through the CLI with its log");
    let evidence = evidence_path(&log);
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        hour,
        Some(&evidence),
    )
    .expect("the excerpt replays identically from its file");
    let frames = std::fs::read_to_string(&evidence)
        .unwrap()
        .lines()
        .filter(|line| line.contains("\tframe\t"))
        .count();
    assert!(frames >= 200, "{frames} frames; {report}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The log of a run with MSAW attached holds the attachment as a record, and the replay rebuilds
/// the same MSAW state: every frame digest matches.
fn assert_msaw_log_replays(dir: &std::path::Path, safety: &MsawSource, setup: &str) {
    let log = run_logged_with(
        synthetic_rows().as_bytes(),
        dir,
        RegionalCliProfile::Default,
        safety,
    );
    let evidence = evidence_path(&log);
    let lines = std::fs::read_to_string(&evidence).unwrap();
    assert!(lines.contains(setup), "{lines}");
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        safety,
        options(RegionalCliProfile::Default),
        Some(&evidence),
    )
    .expect("replay matches the live MSAW evidence");
    assert!(report.contains("replay matches live evidence"), "{report}");
}

// REQ: OA-REG-077
#[test]
fn the_synthetic_msaw_path_replays_identically_from_its_log() {
    let dir = temp("msaw-synthetic");
    assert_msaw_log_replays(&dir, &MsawSource::Synthetic, "msaw synthetic");
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-077
#[test]
fn the_manifest_msaw_path_replays_identically_from_its_log() {
    let dir = temp("msaw-manifest");
    std::fs::write(
        dir.join("config.cfg"),
        include_str!("../../oa-msaw/testdata/dev.cfg")
            .replace("max_tracks = 8192", "max_tracks = 32")
            .replace("max_open = 4096", "max_open = 32")
            .replace("track_budget = 2048", "track_budget = 32")
            .replace("alert_log_capacity = 262144", "alert_log_capacity = 128")
            .replace("skip_log_capacity = 262144", "skip_log_capacity = 128"),
    )
    .unwrap();
    std::fs::write(
        dir.join("metar.json"),
        r#"[{"icaoId":"KMNM","receiptTime":"1970-01-01T00:00:00.500Z","obsTime":1,"reportTime":"1970-01-01T00:00:00.500Z","temp":6.1,"dewp":-0.6,"wdir":330,"wspd":9,"visib":"10+","altim":1023.8,"slp":1024.3,"qcField":14,"metarType":"METAR","rawOb":"METAR KMNM 010000Z AUTO 33009KT 10SM CLR 06/M01 A3023 RMK AO2","lat":45.126,"lon":-87.639,"elev":188,"name":"Menominee","cover":"CLR","clouds":[],"fltCat":"VFR"}]"#,
    )
    .unwrap();
    let manifest = dir.join("msaw-inputs.tsv");
    std::fs::write(
        &manifest,
        "OA-MSAW-INPUTS\t1\nCONFIG\tconfig.cfg\nMETAR\t500\tmetar.json\n",
    )
    .unwrap();
    assert_msaw_log_replays(&dir, &MsawSource::Manifest(manifest), "msaw manifest");
    let _ = std::fs::remove_dir_all(&dir);
}

fn run_free(bytes: &[u8], dir: &std::path::Path) {
    run_session_with_radar(
        SessionInput {
            bytes,
            radar: None,
            input_log: None,
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(RegionalCliProfile::Default),
        None,
    )
    .expect("free session runs");
}

// REQ: OA-REG-078
#[test]
fn a_cli_session_whose_log_fills_publishes_every_frame_and_says_so() {
    let rows = synthetic_rows();
    let free = temp("fills-free");
    run_free(rows.as_bytes(), &free);
    let dir = temp("fills");
    // The next file cannot be made: a folder has its unnamed name.
    let unnamed = format!("input.oalog.000001.new-{}", std::process::id());
    std::fs::create_dir(dir.join(unnamed)).unwrap();
    // Six records fit, the rules of the entry records and of the traffic and four cutoffs; the session has more.
    oa_regional_session::input_log_file::set_thread_limits(Some((6, u64::MAX)));
    let log = run_logged(rows.as_bytes(), &dir, RegionalCliProfile::Default);
    oa_regional_session::input_log_file::set_thread_limits(None);
    // Every frame was published, as with no log.
    let manifest =
        |dir: &std::path::Path| std::fs::read_to_string(dir.join("out/manifest.tsv")).unwrap();
    // The manifest is that of the free run with two lines more: the log it is of, and its stop.
    assert_eq!(
        manifest(&dir).lines().count(),
        manifest(&free).lines().count() + 2
    );
    let stop = manifest(&dir)
        .lines()
        .find(|line| line.starts_with("input_log_stopped\t"))
        .map(str::to_owned)
        .expect("the manifest names the stop");
    assert!(stop.starts_with("input_log_stopped\t6\t"), "{stop}");
    assert!(stop.contains("input log full"), "{stop}");
    // A run whose log is a part of it is not marked complete: its marker says what it is.
    assert!(free.join("out/COMPLETE").exists());
    assert!(!dir.join("out/COMPLETE").exists());
    let marker = std::fs::read_to_string(dir.join("out/CLOSED_LOG_PARTIAL")).unwrap();
    assert_eq!(marker.lines().nth(1), Some(stop.as_str()));
    // The evidence file says where logging stopped, why, and how many inputs went unlogged.
    let evidence = std::fs::read_to_string(evidence_path(&log)).unwrap();
    let lines: Vec<&str> = evidence.lines().collect();
    let stopped = lines
        .iter()
        .find(|line| line.starts_with("stopped\t"))
        .expect("a stop line");
    assert!(
        stopped.starts_with("stopped\t6\tinput log full"),
        "{stopped}"
    );
    let unlogged = lines.last().unwrap();
    assert!(unlogged.starts_with("unlogged\t"), "{unlogged}");
    assert!(unlogged["unlogged\t".len()..].parse::<u64>().unwrap() > 0);
    // The six records it holds replay to the live evidence of those records.
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(RegionalCliProfile::Default),
        Some(&evidence_path(&log)),
    )
    .expect("the valid prefix matches the live evidence");
    assert!(
        report.contains("replay matches live evidence: 6 records"),
        "{report}"
    );
    assert!(report.contains("INPUT LOG STOPPED AT "), "{report}");
    assert!(
        report.ends_with("AND FOR NOTHING AFTER IT"),
        "the last thing said is until when it vouches: {report}"
    );
    // The strip first says that the next file could not be started, where the evidence has the notice,
    // and then that the log stopped. Frames before the first of the two are those of the free run,
    // byte for byte; each later frame is the same frame (same time, same file) with a strip line drawn.
    let told = lines
        .iter()
        .take_while(|line| !line.ends_with("host notice 10 1") && !line.starts_with("stopped\t"))
        .filter(|line| line.contains("\tframe\t"))
        .count();
    assert!((1..=4).contains(&told), "{evidence}");
    let (live_text, free_text) = (manifest(&dir), manifest(&free));
    let frames = |text: &str| -> Vec<Vec<String>> {
        text.lines()
            .filter(|line| line.starts_with("frame\t"))
            .map(|line| line.split('\t').map(str::to_owned).collect())
            .collect()
    };
    let (live_frames, free_frames) = (frames(&live_text), frames(&free_text));
    assert_eq!(live_frames.len(), 6);
    for (index, (live, free)) in live_frames.iter().zip(&free_frames).enumerate() {
        assert_eq!(live[..4], free[..4], "frame {index}");
        if index < told {
            assert_eq!(live, free, "frame {index} is before the strip line");
        } else {
            assert_ne!(live[4..], free[4..], "frame {index} carries the strip line");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&free);
}

fn route_options() -> RegionalSessionOptions {
    RegionalSessionOptions {
        route_conform: Some(oa_regional_session::route_conform::RouteConformSetup {
            limit_mm: 1_852_000,
            raise_after: 2,
            clear_after: 2,
            gap_s: 3_600,
            work_cap: 1_000,
        }),
        ..options(RegionalCliProfile::Default)
    }
}

fn run_with(options: RegionalSessionOptions, dir: &std::path::Path) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: synthetic_rows().as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options,
        None,
    )
    .expect("logged session runs");
    log
}

// A run with the five settings logs them once, as the first thing the replay needs, and the
// replay from the file gives the same evidence; a run without them has no such record.
// REQ: OA-FLT-062
#[test]
fn the_route_settings_are_logged_and_replay_with_identical_evidence_and_are_absent_without() {
    let dir = temp("route");
    let log = run_with(route_options(), &dir);
    let evidence = evidence_path(&log);
    let report = replay_input_log(
        &log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        route_options(),
        Some(&evidence),
    )
    .expect("replay from disk matches the live evidence");
    assert!(report.contains("replay matches live evidence"), "{report}");
    let lines = String::from_utf8(oa_sealed::read(&evidence).unwrap()).unwrap();
    assert_eq!(
        lines.matches("route conformance on").count(),
        1,
        "the settings are one record"
    );
    // A run without the settings logs no such record, and its log is the shorter by that record.
    let plain_dir = temp("route-plain");
    let plain_log = run_with(options(RegionalCliProfile::Default), &plain_dir);
    let plain = String::from_utf8(oa_sealed::read(evidence_path(&plain_log)).unwrap()).unwrap();
    assert!(!plain.contains("route conformance on"));
    let (with, without) = (
        oa_sealed::read(&log).unwrap(),
        oa_sealed::read(&plain_log).unwrap(),
    );
    assert!(with.len() > without.len());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&plain_dir);
}

/// A session input that holds one controller entry. The entry is refused (its flight is not
/// there), which is enough: what the test is about is whether a chain stands behind it.
fn input_with_a_controller_entry() -> String {
    let mut text = synthetic_rows();
    text.push_str("v1\t78000000000\t78000000000\t100\tFLIGHT\t00000000000000000000000000000001\tABC101\tZAU1\tCOMMAND\tPLAN00000001\t1\t1\t1\tASSIGNED\t12000\n");
    text
}

fn run_entries(entry_audit: Option<&std::path::Path>, dir: &std::path::Path) -> Result<(), String> {
    run_session_with_radar(
        SessionInput {
            bytes: input_with_a_controller_entry().as_bytes(),
            radar: None,
            input_log: None,
            entry_audit,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(RegionalCliProfile::Default),
        None,
    )
}

// Derivation: the input holds one COMMAND row. With no --entry-audit the program refuses to start
// and names the option; no output directory is made. With a new chain file the session runs and
// the refused entry is on the chain (the file exists only once a record is written).
// REQ: OA-AUDIT-017, OA-REG-077
#[test]
fn an_input_with_controller_entries_needs_an_entry_audit_chain_to_start() {
    let dir = temp("entry-audit-required");
    let error = run_entries(None, &dir).expect_err("no chain, no start");
    assert!(error.contains("--entry-audit FILE"), "{error}");
    assert!(!dir.join("out").exists(), "nothing was started");

    let chain = dir.join("entry.audit");
    run_entries(Some(&chain), &dir).expect("a chain is configured");
    assert!(
        std::fs::metadata(&chain).is_ok_and(|m| m.len() > 0),
        "the entry is on the chain"
    );
    // A chain that already holds records cannot be started again, and the run says so instead of
    // going on without one.
    let again = temp("entry-audit-left-behind");
    let error = run_entries(Some(&chain), &again).expect_err("a chain left behind");
    assert!(!error.contains("--entry-audit FILE"), "{error}");
    // An input with no entries starts without one.
    let quiet = temp("entry-audit-not-needed");
    run_session_with_radar(
        SessionInput {
            bytes: synthetic_rows().as_bytes(),
            radar: None,
            input_log: None,
            entry_audit: None,
            weather: None,
        },
        &quiet.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(RegionalCliProfile::Default),
        None,
    )
    .expect("no entries, no chain needed");
}

// Derivation: a run with a chain opens it with what it was started on and closes it with why it
// ended. The frames' evidence holds the end of the chain, so the replay that matches it wrote the
// same records.
// REQ: OA-AUDIT-019, OA-REG-077
#[test]
fn a_run_records_its_start_and_its_end_and_its_log_replays_to_the_same_chain() {
    let bytes = input_with_a_controller_entry();
    for terrain in [MsawSource::Synthetic, MsawSource::Disabled] {
        let dir = temp("session-change");
        let (log, chain) = (dir.join("input.oalog"), dir.join("entry.audit"));
        run_session_with_radar(
            SessionInput {
                bytes: bytes.as_bytes(),
                radar: None,
                input_log: Some(&log),
                entry_audit: Some(&chain),
                weather: None,
            },
            &dir.join("out"),
            &ModelSource::Synthetic,
            &terrain,
            None,
            options(RegionalCliProfile::Default),
            None,
        )
        .expect("the run");
        let told = session_records(&chain);
        assert_eq!(told.len(), 2, "a start and an end: {told:?}");
        let ((first, start), (last, end)) = (&told[0], &told[1]);
        assert_eq!(first, "SESSION START");
        let warning = match terrain {
            MsawSource::Synthetic => "terrain_warning\ton, SYNTHETIC DATA\n",
            _ => "terrain_warning\toff\n",
        };
        let input = format!(
            "input_sha256\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(bytes.as_bytes()))
        );
        for part in ["program\trun\n", "input_log\ton\n", warning, &input] {
            assert!(start.contains(part), "{part}: {start}");
        }
        assert_eq!(last, "SESSION END");
        assert!(end.contains("reason\tthe end of the input\n"), "{end}");
        let report = replay_input_log(
            &log,
            &ModelSource::Synthetic,
            &terrain,
            options(RegionalCliProfile::Default),
            Some(&evidence_path(&log)),
        )
        .expect("the replay matches the live evidence");
        assert!(report.contains("replay matches live evidence"), "{report}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The target and the details of each session record of the chain `path`.
fn session_records(path: &std::path::Path) -> Vec<(String, String)> {
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    let mut file = std::fs::File::open(path).unwrap();
    let mut told = Vec::new();
    let mut take = |record: oa_audit_core::Record| {
        let event = record.event;
        if event.action == oa_audit_core::Action::SessionChange {
            told.push((
                text(&event.target[..usize::from(event.target_len)]),
                text(&event.details[..usize::from(event.details_len)]),
            ));
        }
    };
    // No checkpoint of a run is published, so the chain is read record by record to its end.
    let mut at = oa_audit_log::shell::Verified::genesis();
    loop {
        let next = oa_audit_core::Checkpoint {
            count: at.checkpoint.count + 1,
            tail: [0; 32],
        };
        match oa_audit_log::shell::verify_from(&mut file, at, next, Some(1), &mut take) {
            Ok(reached) => at = reached,
            Err(_) => return told,
        }
    }
}
