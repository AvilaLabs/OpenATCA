#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::input_log::{
    decode_input, encode_input, replay_log_with, Evidence, InputSide, LoggedSession,
};
use crate::input_log_file::FileLog;
use crate::input_log_recover::{resume_from_state, NewLog};
use crate::msaw_bridge::{regional_msaw_cycle, regional_msaw_synthetic};
use crate::msaw_provider::qnh::live::{MetarObs, NO_POSITION};
use crate::msaw_provider::qnh::Qnh;
use crate::standby::{stand_by_from_state, LOG_FILE};
use oa_msaw::MsawTrack;
use oa_safety::inhibit::inhibits_new;
use oa_safety::net::{state_table_new, Area, NetId, NetReport, Reason};

const KORD: u32 = u32::from_be_bytes(*b"KORD");
/// The first station of a set given directly, as the synthetic service's is.
const FIRST: u32 = u32::from_be_bytes(*b"Z001");
/// One inch of mercury, hPa.
const INHG: f64 = 33.8639;

/// A report of KORD, at 41N 87W and elevation 0, at second `obs_s`.
fn report(obs_s: i64, hpa: f64) -> MetarObs {
    MetarObs {
        station: KORD,
        lat_e5: 4_100_000,
        lon_e5: -8_700_000,
        elev_m: 0,
        temp_dc: 150,
        obs_s,
        hpa,
        corrected: false,
    }
}

fn setting(qnh: &mut Qnh, t_s: i64) -> Option<f64> {
    qnh.setting_hpa(41.0, -87.0, t_s)
}

// REQ: OA-MSAW-096
#[test]
fn the_newest_observation_counts_and_only_a_correction_replaces_one() {
    let mut qnh = Qnh::empty(50.0, 3600);
    assert_eq!(qnh.admit(&[report(1000, 1010.0)], 1_000_000), 0);
    assert_eq!(setting(&mut qnh, 1000), Some(1010.0));
    // An older observation that arrives later does not undo the newer one.
    assert_eq!(qnh.admit(&[report(400, 990.0)], 1_010_000), 0);
    assert_eq!(setting(&mut qnh, 1010), Some(1010.0));
    // A second value for the same time without COR is refused and changes nothing.
    assert_eq!(qnh.admit(&[report(1000, 1000.0)], 1_020_000), 1);
    assert_eq!(setting(&mut qnh, 1020), Some(1010.0));
    // The corrected report of that time counts.
    let mut correction = report(1000, 1002.0);
    correction.corrected = true;
    assert_eq!(qnh.admit(&[correction], 1_030_000), 0);
    assert_eq!(setting(&mut qnh, 1030), Some(1002.0));
    // The original arriving again after it neither replaces it nor is refused.
    assert_eq!(qnh.admit(&[report(1000, 1010.0)], 1_040_000), 0);
    assert_eq!(setting(&mut qnh, 1040), Some(1002.0));
    // A station never heard of whose report gives no position cannot be placed.
    let mut nowhere = report(1000, 1000.0);
    nowhere.station = u32::from_be_bytes(*b"KMDW");
    (nowhere.lat_e5, nowhere.lon_e5) = (NO_POSITION, NO_POSITION);
    assert_eq!(qnh.admit(&[nowhere], 1_050_000), 1);
}

// REQ: OA-MSAW-096
#[test]
fn a_setting_counts_from_its_cutoff_inside_a_bucket_already_looked_up() {
    // 1,000 s and 1,010 s are in one 5 minute bucket, which began at 900 s.
    let mut qnh = Qnh::from_stations(vec![(41.0, -87.0, vec![(0, 1013.25)])], 50.0, 3600);
    assert_eq!(setting(&mut qnh, 1000), Some(1013.25));
    let mut newer = report(1005, 990.0);
    newer.station = FIRST;
    qnh.admit(&[newer], 1_010_000);
    assert_eq!(setting(&mut qnh, 1010), Some(990.0));
}

/// An aircraft level at a pressure altitude of 1,500 ft over the 500 ft floor of the test box.
fn level_at_1500() -> MsawTrack {
    MsawTrack {
        lat_deg: 41.0,
        lon_deg: -87.0,
        addr: 0xabc101,
        vel_east_mps: 0.0,
        vel_north_mps: 0.0,
        r95_m: 10.0,
        alt_ft: 1500.0,
        vrate_fpm: 0.0,
        flags: 0,
        ground: oa_msaw::AIRBORNE,
        alt_age_s: 0.0,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    }
}

// REQ: OA-MSAW-096
#[test]
fn a_setting_that_falls_an_inch_brings_the_warning_to_a_level_aircraft() {
    let mut service = regional_msaw_synthetic(4).unwrap();
    let mut states = state_table_new(10_000_000_000, 0).unwrap();
    let mut inhibits = inhibits_new();
    let mut open = |service: &mut RegionalMsaw, second: i64| {
        regional_msaw_cycle(
            service,
            second * 1_000_000_000,
            &[level_at_1500()],
            &mut states,
            &mut inhibits,
        )
        .unwrap()
        .open
        .len()
    };
    // At the standard setting the aircraft is 1,000 ft above the floor, and stays clear of it.
    for second in 100..110 {
        assert_eq!(open(&mut service, second), 0);
    }
    // The station reports 1 inHg less: the same pressure altitude is about 930 ft lower.
    let mut fallen = report(105, 1013.25 - INHG);
    fallen.station = FIRST;
    assert_eq!(service.qnh.admit(&[fallen], 110_000), 0);
    let warned = (110..120).any(|second| open(&mut service, second) == 1);
    assert!(warned);
    assert!(
        (service.rows[0].alt_ft - 570.0).abs() < 20.0,
        "{}",
        service.rows[0].alt_ft
    );
}

// REQ: OA-MSAW-095
#[test]
fn the_altimeter_records_come_back_from_the_log_as_they_went() {
    let mut unknown = report(7, 1000.5);
    (unknown.elev_m, unknown.temp_dc, unknown.corrected) = (i16::MIN, i16::MIN, true);
    let records = [
        MetarRecord::Watched,
        MetarRecord::File {
            size: 900,
            sha256: [5; 32],
            stored: false,
            received_ms: 12_345,
            refused: 2,
            reports: vec![report(3, 1013.25), unknown],
        },
        MetarRecord::Trouble {
            trouble: 2,
            on: true,
        },
    ];
    for record in records {
        let input = LogInput::Metar(record);
        let (kind, body) = encode_input(&input).unwrap();
        assert_eq!(decode_input(kind, &body).unwrap(), input);
    }
}

// REQ: OA-MSAW-095
#[test]
fn a_state_taken_after_reports_gives_the_settings_to_a_service_made_from_the_files() {
    let mut from = regional_msaw_synthetic(4).unwrap();
    let mut correction = report(1000, 1002.0);
    (correction.station, correction.corrected) = (FIRST, true);
    let mut original = report(1000, 1010.0);
    original.station = FIRST;
    from.qnh.admit(&[correction], 1_000_000);
    from.qnh.set_trouble(NOT_RECORDED, true);
    from.qnh.refuse(1_000_000, 3);
    let mut enc = Enc::new();
    crate::msaw_bridge::regional_msaw_state_encode(&from, &mut enc);
    let mut into = regional_msaw_synthetic(4).unwrap();
    let mut dec = Dec::new(&enc.bytes);
    crate::msaw_bridge::regional_msaw_state_decode(&mut into, &mut dec).unwrap();
    dec.finish().unwrap();
    assert_eq!(setting(&mut into.qnh, 1000), Some(1002.0));
    assert_eq!(into.qnh.trouble(), Some(NOT_RECORDED));
    assert_eq!(into.qnh.stats.metar_refused, 3);
    assert_eq!(into.qnh.live_refusals(1_000_000_000_000), (3, 3));
    // The correction is still known to be one: the original does not replace it.
    assert_eq!(into.qnh.admit(&[original], 1_001_000), 0);
    assert_eq!(setting(&mut into.qnh, 1001), Some(1002.0));
}

// REQ: OA-MSAW-097
#[test]
fn a_folder_not_read_is_said() {
    let mut service = regional_msaw_synthetic(4).unwrap();
    // A session that takes no report says nothing.
    assert_eq!(notice(&service), None);
    service.qnh.admit(&[report(7000, 1010.0)], 7_000_000);
    assert_eq!(notice(&service), None);
    service.qnh.set_trouble(TROUBLE_DIRECTORY, true);
    assert_eq!(notice(&service).as_deref(), Some("METAR FOLDER NOT READ"));
}

// REQ: OA-MSAW-096
#[test]
fn a_report_refused_while_the_session_runs_counts_for_the_age_limit() {
    let mut service = regional_msaw_synthetic(4).unwrap();
    let mut states = state_table_new(10_000_000_000, 0).unwrap();
    let mut inhibits = inhibits_new();
    let mut judged = |service: &mut RegionalMsaw, second: i64| {
        regional_msaw_cycle(
            service,
            second * 1_000_000_000,
            &[level_at_1500()],
            &mut states,
            &mut inhibits,
        )
        .unwrap()
        .report
    };
    let refused = NetReport::Degraded {
        reason: Reason::AltimeterRefused,
        area: Area::Whole,
        count: 1,
    };
    service.qnh.go_live();
    service.qnh.refuse(100_000, 1);
    assert_eq!(judged(&mut service, 200), refused);
    // The stations go on reporting, so nothing else is wrong with the warning.
    assert_eq!(service.qnh.admit(&[report(3650, 1013.25)], 3_650_000), 0);
    assert_eq!(judged(&mut service, 3700), refused);
    assert_eq!(judged(&mut service, 3701), NetReport::Running);
    assert_eq!(
        oa_safety::net::state_latched(&states, NetId::Msaw, Reason::AltimeterRefused),
        0
    );
    assert_eq!(service.qnh.live_refusals(3_702_000_000_000), (1, 0));
}

// REQ: OA-MSAW-096
#[test]
fn a_change_at_ten_thousand_aircraft_reads_few_of_the_stations_for_each() {
    // 2,500 stations over the country, about 0.5 by 1.15 degrees apart, with 12 h of observations.
    let stations = (0..2500u32)
        .map(|i| {
            let lat = 25.0 + f64::from(i / 50) * 0.48;
            let lon = -124.0 + f64::from(i % 50) * 1.15;
            (lat, lon, (0..12).map(|k| (k * 3600, 1013.25)).collect())
        })
        .collect();
    let mut qnh = Qnh::from_stations(stations, 50.0, 3600);
    // Every station reports a fall at once, each under its own identifier.
    let changes: Vec<MetarObs> = qnh
        .identifiers()
        .map(|station| MetarObs {
            station,
            ..report(40_000, 1000.0)
        })
        .collect();
    assert_eq!(changes.len(), 2500);
    assert_eq!(qnh.admit(&changes, 40_000_000), 0);
    let mut read = 0;
    for i in 0..10_000u32 {
        let lat = 25.0 + f64::from(i / 100) * 0.24;
        let lon = -124.0 + f64::from(i % 100) * 0.57;
        read = read.max(qnh.stations_read(lat, lon));
        let (alt, missing) = qnh.datum_ft(lat, lon, 40_000, 3000.0, 100);
        assert!(alt.is_finite() && !missing);
        qnh.cold_ft(lat, lon, 40_000, alt);
    }
    assert!(read <= 40, "{read}");
}

/// 2026-01-01T00:00:00Z.
const NOW_S: i64 = 1_767_225_600;

/// A session whose terrain warning is the synthetic one.
fn session(service: RegionalMsaw) -> RegionalRuntime {
    let model = crate::cli::synthetic_model().unwrap();
    let sha = oa_sha256::sha256(&oa_airspace::core::snapshot::encode(&model).unwrap());
    let mut runtime = crate::runtime::regional_new_with_profile(
        model,
        sha,
        *b"ZAU1",
        crate::surveillance::SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        },
        crate::runtime::SMALL_EDGE_TEST_PROFILE,
    )
    .unwrap();
    crate::runtime::regional_attach_msaw(&mut runtime, service).unwrap();
    runtime
}

/// The step at `second` past [`NOW_S`]: one aircraft level at a pressure altitude of 1,500 ft.
fn step(second: i64) -> LogInput {
    let receipt_ns = (NOW_S + second) * 1_000_000_000;
    let event = crate::NormalizedEvent {
        receipt_ns,
        input_receipt_ns: receipt_ns,
        source_ns: receipt_ns,
        sequence: second as u64,
        source_message_id: None,
        source: crate::SourceKind::Surveillance,
        identity: crate::Identity {
            flight_gufi: 0,
            aircraft_address: 0xabc101,
        },
        centre: *b"ZAU1",
        kind: crate::EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000,
            altitude_ft: Some(1500),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: crate::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    };
    LogInput::Step {
        batch: crate::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events: vec![event],
        },
        stamp: crate::entry_audit::Stamp {
            wall_ms: (NOW_S + second) * 1000,
            monotonic_ns: (second as u64) * 1_000_000_000,
        },
    }
}

// REQ: OA-MSAW-095
#[test]
fn a_report_put_in_the_folder_reaches_the_warning_and_the_log_replays_without_the_folder() {
    let dir = std::env::temp_dir().join(format!("oa-altimeter-session-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut service = regional_msaw_synthetic(16).unwrap();
    service.folder = Some(Folder::new(dir.clone()));
    let mut live = LoggedSession::new(session(service), Vec::new(), 1_000, 1 << 24).unwrap();
    let mut evidence = Vec::new();
    let mut frames = Vec::new();
    for second in 1..=15 {
        if second == 6 {
            let report = format!(
                r#"[{{"icaoId":"KORD","receiptTime":"2026-01-01T00:00:05.000Z","obsTime":{},"temp":15,"altim":979.4,"metarType":"METAR","rawOb":"METAR KORD 010000Z A2892","lat":41,"lon":-87,"elev":0}}]"#,
                NOW_S + 5
            );
            std::fs::write(dir.join("kord.json"), report).unwrap();
        }
        let receipt_ns = (NOW_S + second) * 1_000_000_000;
        let mut inputs = poll(&mut live.runtime, receipt_ns, None, true);
        inputs.push(step(second));
        for input in &inputs {
            let applied = live.apply(input).unwrap();
            evidence.push(applied.evidence);
            frames.extend(applied.frame);
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    let open: Vec<usize> = frames
        .iter()
        .map(|frame| frame.surveillance.msaw.as_ref().unwrap().open.len())
        .collect();
    assert_eq!(open[..5], [0; 5]);
    assert_eq!(open.last(), Some(&1));
    let bytes = live.into_log().into_inner();
    let mut fresh = session(regional_msaw_synthetic(16).unwrap());
    let replayed = replay_log_with(&mut fresh, &mut InputSide::none(), &bytes).unwrap();
    assert_eq!(replayed, evidence);
}

// REQ: OA-MSAW-094
#[test]
fn a_training_session_refuses_the_reports() {
    let mut runtime = session(regional_msaw_synthetic(16).unwrap());
    let training = crate::training::SessionMode::Training;
    crate::runtime::regional_set_session_mode(&mut runtime, training).unwrap();
    assert!(apply(&mut runtime, &MetarRecord::Watched).is_err());
}

/// A JSON file of one KORD report of 28.92 inHg, observed `second` past [`NOW_S`].
fn fallen(second: i64) -> String {
    format!(
        r#"[{{"icaoId":"KORD","receiptTime":"2026-01-01T00:00:05.000Z","obsTime":{},"temp":15,"altim":979.4,"metarType":"METAR","rawOb":"METAR KORD 010000Z A2892","lat":41,"lon":-87,"elev":0}}]"#,
        NOW_S + second
    )
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn watched(dir: &Path) -> RegionalRuntime {
    let mut service = regional_msaw_synthetic(16).unwrap();
    service.folder = Some(Folder::new(dir.to_path_buf()));
    session(service)
}

/// The setting the session's warning has at the aircraft, `second` past [`NOW_S`].
fn held(runtime: &mut RegionalRuntime, second: i64) -> Option<f64> {
    let service = crate::runtime::regional_msaw_mut(runtime).unwrap();
    setting(&mut service.qnh, NOW_S + second)
}

/// The cutoffs `seconds` of a live run that keeps the log at `path`.
fn run(
    (log, runtime, path): (&mut FileLog, &mut RegionalRuntime, &Path),
    dir: &Path,
    seconds: std::ops::RangeInclusive<i64>,
) -> Vec<Evidence> {
    let mut said = Vec::new();
    for second in seconds {
        // A report before the state is taken, and one that only the records after it hold.
        if second == 6 || second == 310 {
            let name = dir.join(format!("{second}.json"));
            std::fs::write(name, fallen(second - 1)).unwrap();
        }
        for input in poll(runtime, (NOW_S + second) * 1_000_000_000, Some(path), true) {
            log.apply(runtime, &input);
        }
        said.push(log.apply(runtime, &step(second)).evidence);
        log.frame_out(runtime);
        let until = Instant::now() + Duration::from_secs(60);
        while !log.states_for_test().0 {
            assert!(Instant::now() < until, "the state thread");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    said
}

// REQ: OA-MSAW-095
#[test]
fn a_restart_and_a_standby_have_the_settings_of_the_folder_without_it() {
    let dir = folder("altimeter-restart-folder");
    let logs = folder("altimeter-restart");
    let path = logs.join("live.oalog");
    let mut whole = watched(&dir);
    let adaptation = crate::runtime::regional_adaptation_sha256(&whole);
    let mut log = FileLog::create(&path, adaptation).unwrap();
    log.go_on_in_new_files();
    log.go_on_at_frame_out();
    log.sync_beside_step();
    log.set_behind_after_for_test(u64::MAX);
    crate::input_log_audit::start(&mut log, &mut whole).unwrap();
    run((&mut log, &mut whole, &path), &dir, 1..=325);
    assert!(log.finish().stop.is_none());
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&dir).unwrap();

    let fresh = || Ok(watched(&dir));
    let standby = logs.join("standby");
    let followed = stand_by_from_state(watched(&dir), &fresh, &path, &standby, None, None).unwrap();
    assert!(followed.from.is_some(), "{:?}", followed.said);
    assert!(followed.in_step(), "{}", followed.text());

    let own = logs.join("own");
    std::fs::create_dir(&own).unwrap();
    let side = || InputSide::in_dir(&own);
    let new = NewLog {
        path: &own.join(LOG_FILE),
        side: &side,
        fresh: &fresh,
    };
    let mut restarted = watched(&dir);
    let (mut log, resumed) = resume_from_state(&path, None, &new, &mut restarted).unwrap();
    assert!(resumed.from.is_some(), "{:?}", resumed.said);
    log.set_behind_after_for_test(u64::MAX);
    assert_eq!(held(&mut restarted, 325), Some(979.4));
    for second in 326..=335 {
        let receipt_ns = (NOW_S + second) * 1_000_000_000;
        for input in poll(&mut restarted, receipt_ns, Some(&own.join(LOG_FILE)), true) {
            log.apply(&mut restarted, &input);
        }
        let again = log.apply(&mut restarted, &step(second));
        assert_eq!(
            again.evidence,
            crate::input_log::apply_input(&mut whole, &step(second)).evidence
        );
        let msaw = again.frame.unwrap().surveillance.msaw.unwrap();
        assert_eq!(msaw.open.len(), 1);
    }
    assert!(log.finish().stop.is_none());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&logs);
}

// REQ: OA-MSAW-094
#[test]
fn a_console_that_never_waits_uses_a_report_within_a_few_cutoffs() {
    let dir = folder("altimeter-console");
    let mut runtime = watched(&dir);
    std::fs::write(dir.join("kord.json"), fallen(0)).unwrap();
    let used = (1..=10).find(|&second| {
        let receipt_ns = (NOW_S + second) * 1_000_000_000;
        for input in poll(&mut runtime, receipt_ns, None, false) {
            crate::input_log::apply_input(&mut runtime, &input);
        }
        // The thread's time between two cutoffs of a console.
        std::thread::sleep(Duration::from_millis(200));
        held(&mut runtime, second) == Some(979.4)
    });
    assert!(used.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
