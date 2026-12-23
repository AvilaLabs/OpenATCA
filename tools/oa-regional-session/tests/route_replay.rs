//! A route deviation judged and alerted in a logged session, through the CLI path to a file:
//! the replay from disk gives the live evidence, frame by frame, and a replay does not read the
//! route settings of its caller (OA-FLT-062).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::{
    replay_input_log, run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile,
    RegionalSessionOptions, SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::route_conform::RouteConformSetup;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const SETTINGS: RouteConformSetup = RouteConformSetup {
    limit_mm: 1_852_000,
    raise_after: 2,
    clear_after: 2,
    gap_s: 3_600,
    work_cap: 1_000,
};
/// 100 km, the library's largest limit; the aircraft is 33 km off its route.
const WIDE: RouteConformSetup = RouteConformSetup {
    limit_mm: 100_000_000,
    ..SETTINGS
};

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-route-replay-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(route_conform: Option<RouteConformSetup>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform,
        crda: None,
        mci: None,
        code_bank: None,
        sua: None,
        wake: None,
        separation: None,
    }
}

/// One aircraft at 41.3 N 86.0 W, 18 NM north of its filed route (FIXA to FIXB, along 41.0 N),
/// for six cutoffs. Surveillance rows lead each cutoff, then flight data, then route rows.
fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    let mut sequence = 0;
    let mut row = |text: &mut String, t: i64, source: &str, body: &str| {
        sequence += 1;
        text.push_str(&format!(
            "v1\t{t}\t{t}\t{sequence}\t{source}\t{:032X}\tABC101\tZAU1\t{body}\n",
            1
        ));
    };
    for second in 1..=6_i64 {
        let t = second * SECOND;
        row(
            &mut text,
            t,
            "SURVEILLANCE",
            "POS\t413000000\t-860000000\t10000\t0\t0\t0\tCALLSIGN\tABC101",
        );
        if second == 1 {
            for body in [
                "FLIGHT\tPLAN\tPLAN00000001\t2",
                "FLIGHT\tADDRESS",
                "FLIGHT\tIDENTITY_PARTIAL\tABC101\t-\t-",
                "FLIGHT\tASSIGNED\t12000",
                "FLIGHT\tOWNER\tSECTOR1",
            ] {
                row(&mut text, t, "FLIGHT", body);
            }
            row(
                &mut text,
                t,
                "ROUTE",
                "FILED_ROUTE\tPLAN00000001\tFIXB\tFIX:FIXA:K1:1:- DCT:FIXB:K1:1:-",
            );
        }
    }
    text
}

/// A logged run; the log's path.
fn run(dir: &Path, route_conform: Option<RouteConformSetup>) -> PathBuf {
    let log = dir.join("input.oalog");
    run_session_with_radar(
        SessionInput {
            bytes: rows().as_bytes(),
            radar: None,
            input_log: Some(&log),
            entry_audit: None,
            weather: None,
        },
        &dir.join("out"),
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        None,
        options(route_conform),
        None,
    )
    .expect("logged session runs");
    log
}

fn replay(
    log: &Path,
    route_conform: Option<RouteConformSetup>,
    check: &Path,
) -> Result<String, String> {
    replay_input_log(
        log,
        &ModelSource::Synthetic,
        &MsawSource::Disabled,
        options(route_conform),
        Some(check),
    )
}

/// The evidence lines of a run, one for each record.
fn evidence(log: &Path) -> Vec<String> {
    String::from_utf8(oa_sealed::read(evidence_path(log)).unwrap())
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

// The deviation is judged: the frames of the run with the setting differ from the run without it
// from the third cutoff, not before. The replay from disk gives the live evidence whatever route
// setting its caller passes (none, the same, a wider limit): it is read from the log.
// REQ: OA-FLT-062
#[test]
fn a_judged_deviation_replays_from_disk_and_the_caller_s_route_settings_are_not_read() {
    let (on_dir, off_dir) = (temp("on"), temp("off"));
    let on = run(&on_dir, Some(SETTINGS));
    let off = run(&off_dir, None);
    let (live_on, live_off) = (evidence(&on), evidence(&off));
    let frame = |lines: &[String], n: u32| {
        lines
            .iter()
            .find(|line| line.contains(&format!("\tframe\t{n}\t")))
            .cloned()
            .unwrap_or_default()
    };
    // Each line starts with its record's number; the frame digests are what the number leaves.
    let digests = |line: String| line.split_once('\t').map(|(_, rest)| rest.to_owned());
    for n in 1..=6 {
        assert!(!frame(&live_on, n).is_empty() && !frame(&live_off, n).is_empty());
    }
    for n in 1..=2 {
        assert_eq!(digests(frame(&live_on, n)), digests(frame(&live_off, n)));
    }
    for n in 3..=6 {
        assert_ne!(
            digests(frame(&live_on, n)),
            digests(frame(&live_off, n)),
            "frame {n}"
        );
    }
    assert!(live_on
        .iter()
        .any(|line| line.contains("route conformance on")));
    assert!(!live_off
        .iter()
        .any(|line| line.contains("route conformance on")));
    for given in [None, Some(SETTINGS), Some(WIDE)] {
        let report = replay(&on, given, &evidence_path(&on)).expect("the log's settings are used");
        assert!(report.contains("replay matches live evidence"), "{report}");
    }
    let _ = std::fs::remove_dir_all(&on_dir);
    let _ = std::fs::remove_dir_all(&off_dir);
}

// A run with another limit has other frames from the cutoff the alert is judged on: the check of
// one run's log against the other's evidence names that frame, and a log checked against the
// evidence of a run without the setting is refused at its first record.
// REQ: OA-FLT-062
#[test]
fn a_replay_checked_against_a_run_with_another_limit_or_none_names_where_it_differs() {
    let (on_dir, wide_dir, off_dir) = (temp("on2"), temp("wide"), temp("off2"));
    let on = run(&on_dir, Some(SETTINGS));
    let wide = run(&wide_dir, Some(WIDE));
    let off = run(&off_dir, None);
    let error = replay(&on, None, &evidence_path(&wide)).unwrap_err();
    assert!(error.contains("(frame 3) differs"), "{error}");
    let error = replay(&on, None, &evidence_path(&off)).unwrap_err();
    assert!(error.starts_with("record 0 differs"), "{error}");
    assert!(error.contains("route conformance on"), "{error}");
    let _ = std::fs::remove_dir_all(&on_dir);
    let _ = std::fs::remove_dir_all(&wide_dir);
    let _ = std::fs::remove_dir_all(&off_dir);
}
