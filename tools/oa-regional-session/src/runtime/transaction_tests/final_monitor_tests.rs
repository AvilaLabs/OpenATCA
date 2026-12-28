//! The parallel-final monitor through the product session: an issued package carrying the pair
//! adaptation, the session start it gates, and the frames it evaluates on every tracker update.
#![allow(clippy::indexing_slicing)]

use super::*;
use crate::final_monitor::test_support::{kord_model, model_with_thresholds};
use crate::final_monitor::{FinalMonitorDegradation, FinalMonitorStatus};
use crate::surveillance::ProductAvailability;
use oa_adapt::manifest::{
    issue_new_package, verify_current, write_new_package, ChangeClass, IssueComponents,
    IssueRequest,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const ADAPTATION: &str = "OAFM-1\nfacility=ZAU\npair=KORD,27L,27R,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n";
const NO_PAIR: &str = "OAFM-1\nfacility=ZAU\n";
const SECOND: i64 = surveillance::SECOND_NS;
/// The lateral spacing of the KORD 27L/27R finals is 2,104 m (6,900 ft); the 2,000 ft NTZ is
/// centred between them, so it spans 305 m either side of the middle line.
const NTZ_HALF_WIDTH_DEG: f64 = 304.8 / 111_194.9;
const MIDDLE_LAT_DEG: f64 = (41.98390033 + 42.0028308) / 2.0;
/// Metres per degree of latitude, and the latitude and longitude of the 27R landing threshold.
const M_PER_DEG: f64 = 111_194.9;
const THRESHOLD_LAT_DEG: f64 = 42.0028308;
const THRESHOLD_LON_DEG: f64 = -87.89908325;

static NEXT: AtomicU64 = AtomicU64::new(0);

fn fresh(label: &str) -> PathBuf {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("oa-final-{label}-{}-{id}", std::process::id()))
}

fn kord_config() -> SurveillanceConfig {
    SurveillanceConfig {
        centre_lat_e7: 419_900_000,
        centre_lon_e7: -878_000_000,
        range_nm: 20.0,
    }
}

/// Issue a package that carries `adaptation` over `model` and start the session from it, as the
/// operator does: the package is verified from disk and the runtime consumes its model.
fn issued_runtime_result(
    model: &Model,
    adaptation: &str,
    profile: RegionalRunProfile,
) -> Result<RegionalRuntime, String> {
    issued_runtime_in_view(model, adaptation, profile, kord_config())
}

fn issued_runtime_in_view(
    model: &Model,
    adaptation: &str,
    profile: RegionalRunProfile,
    config: SurveillanceConfig,
) -> Result<RegionalRuntime, String> {
    let snapshot = oa_airspace::core::snapshot::encode(model).expect("encode adapted model");
    let legacy = fresh("legacy");
    let legacy_pin =
        write_new_package(&legacy, &snapshot, "legacy", "ZAU", "FM-1").expect("legacy package");
    let root = fresh("issued");
    let preset = test_ca_preset_bytes(5556, 1000);
    let (_, pin) = issue_new_package(
        &root,
        &IssueComponents {
            snapshot: &snapshot,
            final_monitor: Some(adaptation.as_bytes()),
            ca_preset: Some(&preset),
            pver_catalog: None,
        },
        &IssueRequest {
            release: "issued-1",
            facility: "ZAU",
            change_ref: "FM-1",
            previous_root: &legacy,
            previous_manifest_sha256: legacy_pin,
            change_class: ChangeClass::Initial,
            issuer_principal_id: "issuer-1",
            approver_principal_id: "approver-2",
            reason: "parallel-final pairs",
        },
    )
    .expect("issue a package with a final-monitor adaptation");
    let package = verify_current(&root, pin).expect("issued package verifies");
    let runtime = regional_new_from_issued_package(package, *b"ZAU1", config, profile);
    let _ = std::fs::remove_dir_all(legacy);
    let _ = std::fs::remove_dir_all(root);
    runtime
}

fn issued_runtime(adaptation: &str) -> RegionalRuntime {
    issued_runtime_result(&kord_model(), adaptation, DEFAULT_REGIONAL_RUN_PROFILE)
        .expect("the KORD pair starts a session")
}

/// A position report with velocity, at an exact source time, received at the next whole second.
fn report(
    time_ns: i64,
    sequence: u64,
    address: u32,
    state: &Track,
    callsign: Option<[u8; 8]>,
    altitude_ft: i32,
) -> NormalizedEvent {
    NormalizedEvent {
        receipt_ns: (time_ns + SECOND - 1) / SECOND * SECOND,
        input_receipt_ns: (time_ns + SECOND - 1) / SECOND * SECOND,
        source_ns: time_ns,
        sequence,
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: address,
        },
        centre: *b"ZAU1",
        kind: EventKind::Position {
            latitude_e7: state.lat_e7(),
            longitude_e7: state.lon_e7(),
            altitude_ft: Some(altitude_ft),
            east_mmps: state.east_mps_mm(),
            north_mmps: state.north_mps_mm(),
            vertical_rate_fpm: Some(0),
            track_callsign: callsign,
            accuracy: crate::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

/// An aircraft in metres east and north of the 27R threshold and its velocity in m/s.
#[derive(Clone, Copy)]
struct Track {
    east_m: f64,
    north_m: f64,
    ve: f64,
    vn: f64,
}

impl Track {
    fn lat_deg(&self) -> f64 {
        THRESHOLD_LAT_DEG + self.north_m / M_PER_DEG
    }
    fn lon_deg(&self) -> f64 {
        THRESHOLD_LON_DEG + self.east_m / (M_PER_DEG * THRESHOLD_LAT_DEG.to_radians().cos())
    }
    fn lat_e7(&self) -> i32 {
        (self.lat_deg() * 1e7).round() as i32
    }
    fn lon_e7(&self) -> i32 {
        (self.lon_deg() * 1e7).round() as i32
    }
    fn east_mps_mm(&self) -> i32 {
        (self.ve * 1000.0).round() as i32
    }
    fn north_mps_mm(&self) -> i32 {
        (self.vn * 1000.0).round() as i32
    }
}

/// The aircraft's state `t` seconds after the start. It is on the 27R final 9,000 m out at 70 m/s
/// westbound. With `blunder_at`, from that second it turns toward the 27L final: 60 m/s west and
/// 30 m/s south, which carries it across the NTZ.
fn flight(t: f64, blunder_at: Option<f64>) -> Track {
    let before = blunder_at.map_or(t, |at| t.min(at));
    let after = blunder_at.map_or(0.0, |at| (t - at).max(0.0));
    Track {
        east_m: 9_000.0 - 70.0 * before - 60.0 * after,
        north_m: -30.0 * after,
        ve: if after > 0.0 { -60.0 } else { -70.0 },
        vn: if after > 0.0 { -30.0 } else { 0.0 },
    }
}

/// One whole-second frame's result.
struct Second {
    second: i64,
    frame: RegionalFrame,
}

/// Run `seconds` one-second frames of one aircraft reporting every `cadence_ns`, skipping the
/// reports whose index is in `missing`. A second aircraft far from the airport reports every
/// second, so the track feed itself stays live as it does with any real traffic: the session
/// withholds the scope when the whole feed is silent, which is a different loss from one slow
/// aircraft. Every second is a declared tick, as in the recorded-hour replay, so the monitor sees
/// one frame per second whether or not the aircraft reported.
fn fly(
    runtime: &mut RegionalRuntime,
    cadence_ns: i64,
    seconds: i64,
    blunder_at: Option<f64>,
    missing: &[i64],
) -> Vec<Second> {
    fly_with_traffic(runtime, cadence_ns, seconds, blunder_at, missing, &[])
}

/// [`fly`] with extra stationary aircraft that report every second with a callsign, so each
/// carries a data block on the scope.
fn fly_with_traffic(
    runtime: &mut RegionalRuntime,
    cadence_ns: i64,
    seconds: i64,
    blunder_at: Option<f64>,
    missing: &[i64],
    stationary: &[Track],
) -> Vec<Second> {
    let mut out = Vec::new();
    let mut index = 1_i64;
    let mut sequence = 1_u64;
    for second in 1..=seconds {
        let mut events = Vec::new();
        while index * cadence_ns <= second * SECOND {
            let time_ns = index * cadence_ns;
            if !missing.contains(&index) {
                let state = flight(time_ns as f64 / 1e9, blunder_at);
                events.push(report(time_ns, sequence, 0x00ab_c001, &state, None, 1_500));
                sequence += 1;
            }
            index += 1;
        }
        let filler = Track {
            east_m: 40_000.0 - 150.0 * second as f64,
            north_m: -60_000.0,
            ve: -150.0,
            vn: 0.0,
        };
        events.push(report(
            second * SECOND,
            sequence,
            0x00ab_c0ff,
            &filler,
            None,
            1_500,
        ));
        sequence += 1;
        for (index, parked) in stationary.iter().enumerate() {
            let mut callsign = *b"N0000\0\0\0";
            callsign[1..5].copy_from_slice(format!("{index:04}").as_bytes());
            events.push(report(
                second * SECOND,
                sequence,
                0x00ab_d000 + index as u32,
                parked,
                Some(callsign),
                // Spaced 1,100 ft apart, more than the 1,000 ft the CA preset separates by, so
                // these parked aircraft raise no conflict alert of their own.
                3_000 + 1_100 * index as i32,
            ));
            sequence += 1;
        }
        let frame = regional_step(
            runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second * SECOND,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("a one-second frame completes");
        out.push(Second { second, frame });
    }
    out
}

fn severity_at(second: &Second) -> Option<crate::final_monitor::RegionalFinalMonitorAlert> {
    second.frame.final_monitor.alerts.first().copied()
}

fn rows_text(runtime: &RegionalRuntime) -> Vec<String> {
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("display text rows")
        .into_iter()
        .map(|row| row.text)
        .collect()
}

// A blunder goes caution, then warning, and both are shown on the strip heading and at the
// aircraft; before it nothing alerts and the monitor is not degraded. At 1.2 s report cadence.
// Mutation killed: skip the monitor on a frame, drop caution, or never reach warning.
// REQ: OA-RWY-030, OA-RWY-015, OA-RWY-017
#[test]
fn a_blunder_goes_from_caution_to_warning_at_1_2_second_cadence() {
    blunder_goes_from_caution_to_warning(1_200_000_000);
}

// The same at the 4.8 s cadence of a long-range radar sweep.
// REQ: OA-RWY-030, OA-RWY-015, OA-RWY-017
#[test]
fn a_blunder_goes_from_caution_to_warning_at_4_8_second_cadence() {
    blunder_goes_from_caution_to_warning(4_800_000_000);
}

fn blunder_goes_from_caution_to_warning(cadence_ns: i64) {
    let mut runtime = issued_runtime(ADAPTATION);
    let blunder_at = 45.0;
    let seconds = 80;
    let run = fly(&mut runtime, cadence_ns, seconds, Some(blunder_at), &[]);
    // Until the tracker publishes a product the monitor says so, per frame; from the first
    // product on it is never degraded at a normal cadence.
    let first_product = run
        .iter()
        .position(|entry| entry.frame.surveillance.track_product == ProductAvailability::Available)
        .expect("the tracker publishes a product");
    assert!(first_product < 20, "the product starts within 20 s");
    for entry in &run[..first_product] {
        assert_eq!(
            entry.frame.final_monitor.status,
            FinalMonitorStatus::Degraded(FinalMonitorDegradation::SurveillanceUnavailable),
            "second {}",
            entry.second
        );
    }
    for entry in &run[first_product..] {
        assert_eq!(
            entry.frame.final_monitor.status,
            FinalMonitorStatus::Available,
            "a normal {} s cadence is not degraded at second {}",
            cadence_ns as f64 / 1e9,
            entry.second
        );
        assert!(entry.frame.final_monitor.degraded.is_empty());
    }
    let first_caution = run
        .iter()
        .position(|entry| {
            severity_at(entry)
                .is_some_and(|a| a.severity == oa_runway::final_monitor::FinalSeverity::Caution)
        })
        .expect("the blunder raises a caution");
    let first_warning = run
        .iter()
        .position(|entry| {
            severity_at(entry)
                .is_some_and(|a| a.severity == oa_runway::final_monitor::FinalSeverity::Warning)
        })
        .expect("the blunder raises a warning");
    assert!(first_caution < first_warning, "caution comes first");
    // Nothing alerts before the aircraft leaves its final, and a warning, once raised, holds.
    assert!(run.iter().take(first_caution).all(|entry| entry
        .frame
        .final_monitor
        .alerts
        .is_empty()));
    assert!(
        run[first_caution].second as f64 >= blunder_at,
        "no alert before the turn: first caution at {}",
        run[first_caution].second
    );
    // Between the first caution and the first warning no frame holds a warning. At the 1.2 s
    // cadence the caution is also continuous. At 4.8 s the tracker's velocity overshoots for a
    // second after each sparse report that follows the turn, so a caution can appear for one
    // frame and clear on the next report's smoother estimate before the aircraft nears the NTZ.
    assert!(run[first_caution..first_warning].iter().all(|entry| {
        entry
            .frame
            .final_monitor
            .alerts
            .iter()
            .all(|a| a.severity == oa_runway::final_monitor::FinalSeverity::Caution)
    }));
    if cadence_ns == 1_200_000_000 {
        assert!(run[first_caution..first_warning]
            .iter()
            .all(|entry| severity_at(entry).is_some()));
    }
    assert!(run[first_warning..].iter().all(|entry| {
        severity_at(entry)
            .is_some_and(|a| a.severity == oa_runway::final_monitor::FinalSeverity::Warning)
    }));
    // The warning is raised with the aircraft inside the NTZ, by the track the monitor saw.
    let warning_frame = &run[first_warning].frame;
    let track = warning_frame
        .surveillance
        .tracks
        .iter()
        .find(|track| track.address == 0x00ab_c001)
        .expect("the alerting aircraft is a confirmed track");
    let offset = (f64::from(track.lat_e7) / 1e7 - MIDDLE_LAT_DEG).abs();
    assert!(
        offset <= NTZ_HALF_WIDTH_DEG + 0.0004,
        "the warning aircraft is in the NTZ: {offset} deg from the middle line"
    );
    // The strip names the counts, and the aircraft carries its marker, after this frame.
    let caution_run = fly_once_text(cadence_ns, blunder_at, run[first_caution].second);
    assert!(
        caution_run
            .iter()
            .any(|text| text.starts_with("FINAL WARNING 0 CAUTION 1")),
        "strip heading at the first caution: {caution_run:?}"
    );
    let warning_run = fly_once_text(cadence_ns, blunder_at, run[first_warning].second);
    assert!(
        warning_run
            .iter()
            .any(|text| text.starts_with("FINAL WARNING 1 CAUTION 0")),
        "strip heading at the first warning: {warning_run:?}"
    );
    assert!(
        warning_run.iter().any(|text| text == "W"),
        "the aircraft's warning letter"
    );
}

/// The display text rows after the frame at `until` seconds of the blunder scenario.
fn fly_once_text(cadence_ns: i64, blunder_at: f64, until: i64) -> Vec<String> {
    let mut runtime = issued_runtime(ADAPTATION);
    let _ = fly(&mut runtime, cadence_ns, until, Some(blunder_at), &[]);
    rows_text(&runtime)
}

// A gap longer than 4.8 s between an aircraft's reports degrades it: the frames whose newest
// prediction input is 4.8 s old or older say so on the strip and at the aircraft, and the next
// report ends it. The 4.8 s cadence itself never does (the blunder tests above). Report 3 of 9.6,
// 14.4 and 19.2 s is lost, so the newest input at second 15 is the one at 9.6 s: 5.4 s old.
// Mutation killed: never degrade, degrade at 4.8 s cadence, or degrade silently.
// REQ: OA-RWY-030, OA-RWY-016, OA-RWY-019
#[test]
fn a_gap_longer_than_4_8_seconds_is_degraded_per_aircraft_and_on_the_strip() {
    let mut runtime = issued_runtime(ADAPTATION);
    let run = fly(&mut runtime, 4_800_000_000, 40, None, &[3]);
    let degraded: Vec<i64> = run
        .iter()
        .filter(|entry| {
            matches!(
                entry.frame.final_monitor.status,
                FinalMonitorStatus::Degraded(FinalMonitorDegradation::StalePrediction)
            )
        })
        .map(|entry| entry.second)
        .collect();
    assert_eq!(degraded, [15, 16, 17, 18, 19]);
    for entry in &run {
        let listed = &entry.frame.final_monitor.degraded;
        if degraded.contains(&entry.second) {
            assert_eq!(listed.len(), 1, "second {}", entry.second);
            assert_eq!(listed[0].address, 0x00ab_c001);
            assert!(entry.frame.final_monitor.alerts.is_empty());
            let age = entry
                .frame
                .final_monitor
                .timing
                .expect("a degraded evaluation reports its timing")
                .prediction_age_ns;
            assert!(age >= 4_800_000_000, "second {}: {age} ns", entry.second);
        } else {
            assert!(listed.is_empty(), "second {}", entry.second);
        }
    }
    // The strip and the aircraft say so at second 17, and not at second 14 or 20.
    for (until, expect) in [(14, false), (17, true), (20, false)] {
        let mut runtime = issued_runtime(ADAPTATION);
        let _ = fly(&mut runtime, 4_800_000_000, until, None, &[3]);
        let rows = rows_text(&runtime);
        let heading = rows
            .iter()
            .any(|text| text.starts_with("FINAL DEGRADED") && text.contains("PROTECTION LOST 1"));
        let marker = rows.iter().any(|text| text == "L");
        assert_eq!(heading, expect, "strip heading at second {until}: {rows:?}");
        assert_eq!(
            marker, expect,
            "aircraft marker at second {until}: {rows:?}"
        );
    }
}

// With no pair in the adaptation there is no monitor, and every frame and the run settings say so.
// REQ: OA-RWY-030, OA-RWY-014
#[test]
fn an_adaptation_with_no_pair_runs_no_monitor_and_says_so() {
    let mut runtime = issued_runtime(NO_PAIR);
    let run = fly(&mut runtime, 1_200_000_000, 12, None, &[]);
    for entry in &run {
        assert_eq!(
            entry.frame.final_monitor.status,
            FinalMonitorStatus::NotConfigured
        );
        assert!(entry.frame.final_monitor.pairs.is_empty());
        assert!(entry.frame.final_monitor.alerts.is_empty());
    }
    let text = regional_final_monitor_settings_text(&runtime);
    assert_eq!(
        text,
        format!(
            "FINAL_monitor\tnot configured\nFINAL_pairs\t0\nFINAL_adaptation_sha256\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(NO_PAIR.as_bytes()))
        )
    );
    assert!(rows_text(&runtime)
        .iter()
        .all(|row| !row.starts_with("FINAL")));
    // A session built without any issued adaptation is the same: not configured.
    let model = synthetic_model().expect("public synthetic model");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode");
    let mut plain = regional_new(model, oa_sha256::sha256(&snapshot), *b"ZAU1", kord_config())
        .expect("plain session");
    let frame = regional_step(
        &mut plain,
        &ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: SECOND,
            source_clock_regressions: 0,
            events: Vec::new(),
        },
    )
    .expect("frame");
    assert_eq!(
        frame.final_monitor.status,
        FinalMonitorStatus::NotConfigured
    );
    assert_eq!(
        regional_final_monitor_settings_text(&plain),
        "FINAL_monitor\tnot configured\nFINAL_pairs\t0\n"
    );
}

// The configured session publishes each pair with the values it runs on.
// REQ: OA-RWY-030, OA-RWY-014
#[test]
fn the_run_settings_publish_each_pair_and_the_adaptation_digest() {
    let runtime = issued_runtime(ADAPTATION);
    assert_eq!(
        regional_final_monitor_settings_text(&runtime),
        format!(
            "FINAL_monitor\tconfigured\nFINAL_pairs\t1\nFINAL_adaptation_sha256\t{}\nFINAL_pair_1\tKORD 27L/27R ntz_ft 2000 lookahead_ms 10000 update_ms 1000 min_separation_ft 3100 extension_m 10000\n",
            oa_sha256::to_hex(&oa_sha256::sha256(ADAPTATION.as_bytes()))
        )
    );
}

fn refusal(model: &Model, adaptation: &str) -> String {
    issued_runtime_result(model, adaptation, DEFAULT_REGIONAL_RUN_PROFILE)
        .err()
        .expect("the session start is refused")
}

// A pair the runway geometry refuses, or the model cannot place, refuses session start with the
// reason, and no session runs on the pairs that remain.
// Mutation killed: start without a pair that cannot be prepared, or lose its reason.
// REQ: OA-RWY-030, OA-RWY-014, OA-RWY-018
#[test]
fn a_pair_that_cannot_be_prepared_refuses_session_start_with_the_reason() {
    // 8,000 ft minimum separation is more than the 6,900 ft between the KORD finals: the NTZ would
    // consume it.
    let too_close = ADAPTATION.replace("min_separation_ft=3100", "min_separation_ft=8000");
    let reason = refusal(&kord_model(), &too_close);
    assert!(
        reason.starts_with("final-monitor pair KORD 27L/27R refused: "),
        "{reason}"
    );
    assert!(reason.contains("separation"), "{reason}");
    // A good pair after it does not rescue the session.
    let second_pair = format!(
        "{too_close}pair=KORD,09R,09L,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n"
    );
    assert!(refusal(&kord_model(), &second_pair).contains("separation"));
    // The model holds no threshold for an end.
    let reason = refusal(&model_with_thresholds(&[]), ADAPTATION);
    assert!(
        reason.contains("the adapted model holds no landing threshold for KORD 27L"),
        "{reason}"
    );
    // Evaluation interval above the tracker's output period would skip frames.
    let slow = ADAPTATION.replace("update_ms=1000", "update_ms=2000");
    assert!(refusal(&kord_model(), &slow).contains("above the tracker output period"));
    // An end with no reciprocal in the model cannot give its runway direction.
    let lone = model_with_thresholds(&[
        ("KORD", "27L", 419_839_003, -878_901_549),
        ("KORD", "27R", 420_028_308, -878_990_833),
    ]);
    assert!(refusal(&lone, ADAPTATION).contains("the adapted model holds no landing threshold"));
}

// Mutation killed: skip the pair-geometry derivation when the adaptation names a good pair.
// REQ: OA-RWY-030, OA-RWY-018
#[test]
fn the_good_pair_starts_and_a_second_pair_is_configured_too() {
    let two = format!(
        "{ADAPTATION}pair=KORD,09R,09L,ntz_ft=2000,lookahead_ms=10000,update_ms=1000,min_separation_ft=3100,extension_m=10000\n"
    );
    let runtime = issued_runtime(&two);
    assert!(regional_final_monitor_settings_text(&runtime).contains("FINAL_pairs\t2\n"));
    assert!(regional_final_monitor_settings_text(&runtime).contains("FINAL_pair_2\tKORD 09R/09L"));
}

/// The real adsb.lol excerpt of the ZAU box (2026-11-14 21:00:00Z to 21:05:00Z, ODbL), run
/// through the product session with KORD 27L/27R configured: its frames, one per second, and the
/// source report times of every aircraft in it.
fn real_excerpt_run() -> (
    Vec<RegionalFrame>,
    std::collections::BTreeMap<u32, Vec<i64>>,
) {
    use crate::recordings_cli::convert_recorded_hour_window_scoped;
    use crate::recordings_reader::{RecordingInput, RecordingSource};
    use std::collections::BTreeMap;

    const FROM_NS: i64 = 1_794_690_000 * SECOND;
    const TO_NS: i64 = FROM_NS + 300 * SECOND;
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/adsblol/zau-2026.11.14-2100-2105Z.oaf");
    // The full-day partition needs both streams; the SFDPS side holds one status frame and no
    // flight data, so every aircraft here is a bare ADS-B track.
    let sfdps = fresh("sfdps").with_extension("oaf");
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
    .expect("encode SFDPS status frame");
    status.truncate(len);
    std::fs::write(&sfdps, status).expect("write SFDPS status stream");
    let converted = convert_recorded_hour_window_scoped(
        &[
            RecordingInput {
                source: RecordingSource::Adsb,
                path,
            },
            RecordingInput {
                source: RecordingSource::Sfdps,
                path: sfdps.clone(),
            },
        ],
        *b"ZAU1",
        (FROM_NS, TO_NS),
        None,
    )
    .expect("the committed excerpt converts to normalized events");
    let _ = std::fs::remove_file(sfdps);
    let mut by_second: BTreeMap<i64, Vec<NormalizedEvent>> = BTreeMap::new();
    let mut reports: BTreeMap<u32, Vec<i64>> = BTreeMap::new();
    for line in converted.normalized_tsv.lines().skip(1) {
        let event = crate::input::parse_event_line(line).expect("normalized row reparses");
        reports
            .entry(event.identity.aircraft_address)
            .or_default()
            .push(event.source_ns);
        by_second.entry(event.receipt_ns).or_default().push(event);
    }
    let first = *by_second.keys().next().expect("the excerpt has events");
    let last = *by_second
        .keys()
        .next_back()
        .expect("the excerpt has events");
    let mut runtime = issued_runtime_result(
        &kord_model(),
        ADAPTATION,
        RegionalRunProfile::recorded_peak_rendered(),
    )
    .expect("the KORD pair starts a session");
    let mut frames = Vec::new();
    let mut cutoff = first;
    while cutoff <= last {
        let events = by_second.remove(&cutoff).unwrap_or_default();
        frames.push(
            regional_step(
                &mut runtime,
                &ReceiptBatch {
                    route_text: Default::default(),
                    receipt_ns: cutoff,
                    source_clock_regressions: 0,
                    events,
                },
            )
            .expect("a one-second frame completes"),
        );
        cutoff += SECOND;
    }
    (frames, reports)
}

// Five minutes of real traffic through the product session with KORD 27L/27R configured. The
// monitor gives no caution and no warning: no aircraft in the excerpt blundered toward the NTZ, and
// the 681 aircraft of the excerpt, the ones on the finals included (a46d70 on the 27R centreline
// about 3 km out, a7f7a0 closing on 27L from 480 m north of its centreline), raise none. The one
// finding is a data gap, reported and not hidden: a7f7a0 sent no ADS-B report for 5.0 to 8.0 s at
// seconds 13 to 15, 20 to 23, 99 and 100 of the excerpt, so its prediction input was older than
// 4.8 s on 9 of the 300 frames. Each is shown as degraded for that aircraft and on the pair, and
// checked below against the tracker's own newest input and against the raw report times. The
// other aircraft on the finals were not degraded by it: it is left out of their evaluation.
// Mutation killed: alert on traffic that is not on a final, drop the stale degradation, or flag
// an aircraft whose newest report is under 4.8 s old.
// REQ: OA-RWY-030, OA-RWY-015, OA-RWY-016, OA-RWY-017, OA-RWY-019
#[test]
fn real_traffic_at_kord_gives_no_false_alert_and_reports_every_stale_gap() {
    let (frames, reports) = real_excerpt_run();
    assert_eq!(frames.len(), 300);
    let mut cautions = 0;
    let mut warnings = 0;
    let mut degraded_frames = 0;
    let mut degraded_rows = 0;
    let mut on_final = 0u32;
    let mut aircraft_frames = 0u32;
    let mut degraded_addresses = std::collections::BTreeSet::new();
    for frame in &frames {
        let monitor = &frame.final_monitor;
        for pair in &monitor.pairs {
            on_final = on_final.max(u32::from(pair.tracks));
            aircraft_frames += u32::from(pair.tracks);
        }
        for alert in &monitor.alerts {
            match alert.severity {
                oa_runway::final_monitor::FinalSeverity::Caution => cautions += 1,
                oa_runway::final_monitor::FinalSeverity::Warning => warnings += 1,
            }
        }
        if matches!(monitor.status, FinalMonitorStatus::Degraded(_)) {
            degraded_frames += 1;
            assert_eq!(
                monitor.status,
                FinalMonitorStatus::Degraded(FinalMonitorDegradation::StalePrediction)
            );
        } else {
            assert!(monitor.degraded.is_empty());
        }
        for track in &monitor.degraded {
            degraded_rows += 1;
            degraded_addresses.insert(track.address);
            // Two independent oracles: the tracker's own newest input of that aircraft in this
            // frame is more than 4.8 s old, and so is the newest raw report in the excerpt.
            let newest = frame
                .surveillance
                .tracks
                .iter()
                .find(|observed| observed.address == track.address)
                .expect("a degraded aircraft is a confirmed track")
                .newest_source_ns;
            let age = frame.surveillance.time_ns - newest;
            assert!(
                age > 4_800_000_000,
                "{:06x}: newest input {age} ns old",
                track.address
            );
            let raw = reports[&track.address]
                .iter()
                .filter(|time| **time <= frame.surveillance.time_ns)
                .max()
                .copied()
                .expect("a degraded aircraft has reported");
            assert_eq!(
                frame.surveillance.time_ns - raw,
                age,
                "{:06x}",
                track.address
            );
        }
    }
    // The corridor held two aircraft at most (a46d70 and a7f7a0), 138 aircraft-frames in all: the
    // monitor evaluated real traffic on the finals and did not look at the other 679 aircraft.
    assert_eq!((on_final, aircraft_frames), (2, 138));
    // Zero false cautions and warnings.
    assert_eq!((cautions, warnings), (0, 0));
    assert_eq!((degraded_frames, degraded_rows), (9, 9));
    assert_eq!(
        degraded_addresses.into_iter().collect::<Vec<_>>(),
        [0x00a7_f7a0]
    );
}

// The final-monitor strip rows and markers are obstacles to the data blocks, and the blocks that
// still cannot be placed are counted (OA-DSP-085) on the compact canvas with a warning on the
// scope. Eleven parked aircraft with callsigns sit beside the NTZ in a 2 NM view, the blunder reaches
// its warning, and the notice names exactly the blocks that were not drawn.
// Mutation killed: leave the final heading, marker or its label out of the block obstacles, or
// lose the unplaced-block count when final-monitor text is on the scope.
// REQ: OA-RWY-030, OA-RWY-017, OA-DSP-085
#[test]
fn final_monitor_text_is_an_obstacle_to_data_blocks_and_unplaced_blocks_are_counted() {
    unplaced_blocks_scene(1200, 360, false);
}

// The same scene on canvases that hold the coast list and the status area, with both drawn: the
// final-monitor rows, the marker and the notice stay as drawn, every drawn row is clear of the
// others outside the furniture's own pitch, and the notice counts exactly the blocks not drawn.
// REQ: OA-RWY-030, OA-DSP-085, OA-DSP-108, OA-DSP-109
#[test]
fn the_unplaced_blocks_scene_holds_with_the_furniture_on_at_every_width() {
    // 700 px high at the least width: at 600 a data block of this scene is placed over the stamp
    // line at the foot of the frame, with the furniture off as well (the stamp is not an obstacle
    // to the placer), which is a finding recorded apart from the furniture.
    for (width, height) in [(1200, 704), (1600, 1200), (1920, 1080)] {
        unplaced_blocks_scene(width, height, true);
    }
}

fn unplaced_blocks_scene(width: u32, height: u32, furniture: bool) {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.frame_width = width;
    profile.surveillance.frame_height = height;
    profile.surveillance.furniture = furniture;
    let view = SurveillanceConfig {
        centre_lat_e7: 419_934_000,
        centre_lon_e7: -878_500_000,
        range_nm: 2.0,
    };
    let mut runtime = issued_runtime_in_view(&kord_model(), ADAPTATION, profile, view)
        .expect("the KORD pair starts on the compact canvas");
    // Eleven parked aircraft on a 4 by 3 grid, 55 by 70 m apart, between the 27R course and the
    // NTZ where the blunder ends: in the corridor, out of the NTZ, standing still.
    let parked: Vec<Track> = (0..11)
        .map(|index| {
            let column = f64::from(index % 4) - 1.5;
            let row = f64::from(index / 4) - 1.0;
            Track {
                east_m: 4_050.0 + column * 55.0,
                north_m: -250.0 + row * 70.0,
                ve: 0.0,
                vn: 0.0,
            }
        })
        .collect();
    let run = fly_with_traffic(&mut runtime, 1_200_000_000, 75, Some(45.0), &[], &parked);
    let last = run.last().expect("frames ran");
    let alert = severity_at(last).expect("the blunder is a warning at the end");
    assert_eq!(
        alert.severity,
        oa_runway::final_monitor::FinalSeverity::Warning
    );
    let rows = surveillance::surveillance_text_rows(&runtime.surveillance).unwrap();
    let texts: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("FINAL WARNING 1 CAUTION 0")),
        "{texts:?}"
    );
    assert!(texts.contains(&"W"), "the warning aircraft's marker letter");
    // A placed block on this canvas is one altitude row (three digits, hundreds of feet), so the
    // unplaced blocks are the aircraft drawn on the map less the altitude rows on the scope.
    let drawn = last.frame.surveillance.displayed as usize;
    let placed = texts
        .iter()
        .filter(|text| text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_digit()))
        .count();
    if !furniture {
        assert_eq!(
            drawn, 12,
            "13 aircraft are tracked and 12 are on the 2 NM map"
        );
    }
    let unplaced = drawn - placed;
    let notice = format!("DATA BLOCK +{unplaced} NOT PLACED");
    if furniture {
        assert!(
            texts.iter().any(|text| text.starts_with("COAST ")),
            "the coast list is drawn: {texts:?}"
        );
        assert!(texts.iter().any(|text| text.starts_with("RNG ")));
    } else {
        assert!(unplaced >= 1, "the scene is crowded enough to lose a block");
    }
    assert_eq!(
        texts.iter().filter(|text| **text == notice).count(),
        usize::from(unplaced > 0),
        "{texts:?}"
    );
    if unplaced > 0 {
        let warnings = surveillance::surveillance_current_warnings(&runtime.surveillance).unwrap();
        assert!(warnings.contains(&notice));
    }
    super::overflow_pixels::assert_all_text_disjoint(&runtime);
}

/// SHA-256 of everything the product session published for the real excerpt, frame by frame: the
/// frame hash (the scope raster, tracks and alerts), the frame evidence and cutoff audit (the
/// receipts), and the whole surveillance frame (tracks, CA open and closed alerts, MSAW, counters,
/// tracker statistics, track loss and warnings) in its debug text, which is exact for every field.
fn excerpt_output_digest(frames: &[RegionalFrame]) -> String {
    let mut digest = oa_sha256::Sha256::new();
    for frame in frames {
        let text = format!(
            "{}|{}|{:?}|{:?}|{:?}\n",
            frame.sequence,
            oa_sha256::to_hex(&frame.surveillance.frame_sha256),
            frame.input,
            frame.cutoff_audit,
            frame.surveillance
        );
        // The grid work counter is the one output the conflict-alert scan changed (it no longer
        // pays for cells with no aircraft); the pairs, alerts and frames it found are those
        // recorded, so the digest is taken with the counter's value left out.
        let mut text = text;
        while let Some(i) = text.find("grid_work: ") {
            let from = i + "grid_work: ".len();
            let to = from + text[from..].find(|c: char| !c.is_ascii_digit()).unwrap();
            text.replace_range(i..to, "gw: X");
        }
        // The first-report counters are new frame fields, not a change of any recorded output:
        // the digest is taken without them.
        while let Some(i) = text.find("first_reports: FirstReportStats") {
            let to = i + text[i..].find("ground_transitions_applied: ").unwrap();
            text.replace_range(i..to, "");
        }
        // The list of terrain inhibits in force is a new frame field (OA-CA-062); the excerpt has
        // none, so the digest is taken without it and no recorded value moves.
        while let Some(i) = text.find("terrain_inhibits: [") {
            let to = i + text[i..].find("], ").unwrap() + "], ".len();
            text.replace_range(i..to, "");
        }
        digest.update(text.as_bytes()).expect("short message");
    }
    oa_sha256::to_hex(&digest.finalize())
}

// Recorded on origin/main c929299 (the table capacities not yet sized from the profile): the 300
// frames of the real excerpt, with the sizes of the big fixed tables cut, are byte-identical in
// every safety output. Re-recorded with the OLD measurement-age row (OA-DSP-099): tracks, alerts and
// receipts are unchanged; only the pixels and the count of data blocks not placed differ, because a
// stale target's block gains a row. Mutation killed: any change of a track, alert, receipt or frame hash.
// Re-recorded for the ICAO confirmation window and the speed and restart rules: the 300th frame
// shows 7 aircraft that the plain window never confirmed and every other track is byte-identical
// (checked by dumping both runs); the digest also takes the three new tracker counters in the
// frame text.
// Re-recorded for the data block row order (OA-DSP-040, OA-DSP-085): the 300th frame hash only; the
// output digest below prints each frame hash, so it moves with it; no track, alert or receipt does.
// Re-recorded for the altitude deviation count: the frame text prints `altitude_deviation_tracks: 0`
// in the traffic stats; with that text left out the old digest is reproduced, and the 300th frame
// hash is unchanged (the excerpt has no assigned altitude).
// Re-recorded for the alert tags on the live blocks (OA-DSP-101): the 300th frame hash moves
// (a0d48ab0... to 35fe03eb...) because the excerpt has open conflict alerts, whose aircraft now
// carry `CA`; the output digest (bef1108c... to 15b6472d...) takes each frame hash and the tag count
// in the frame text. With the tags left out both old values are reproduced; no track, alert or
// receipt moves.
// Re-recorded for the duplicate-code track count (`duplicate_code_tracks` in the tracker statistics):
// the digest takes the new counter, zero in every frame here; with that one field cut from the frame
// text the digest is the previous one, b849f23b...ccaf, on all 300 frames (checked on d9e527f).
// Re-recorded for the first-report symbols: 92 of the 300 frames draw a symbol, so their frame hashes
// move (the 300th does not); with the symbols off the digest is the old b849f23b...; with them on,
// every track, alert, receipt and counter of all 300 frames is identical and only the hashes differ
// (checked by dumping both runs). The digest is taken without the three new first-report counters.
// Combined pin of the alert tags, duplicate-code count and first-report symbols: with those fields cut from the
// frame text, the first-report symbols off and the session marks off, the digest is b849f23b...ccaf and the
// 300th frame hash a0d48ab0..., those of the base before any of them (checked).
// Re-recorded for the conflict probe: the safety stats in the frame text gained the probe_lines count;
// with that field hidden the digest above is reproduced, and the 300th frame's hash is unchanged.
// Re-recorded (approved by Connor Avila, 4 Dec 2026) for the vertical-rate bound: three position
// reports of 0xa69bb8 carry a vertical rate outside +/-30,000 ft/min. They were refused whole, so
// the track held its 196.65 s position; now only the rate is dropped and the 216.18 s report is
// kept. Frames 217 to 300 differ in that track's source time, position (about 30 m) and r95
// (1,457,568 mm to 10,069 mm at frame 217); no frame hash of the 300 changes. Old digest 5c032bb5...1149.
// Re-recorded (approved by Connor Avila, 5 Dec 2026) for the position gate's timing term
// (OA-TRK-341): 7 aircraft keep reports that were refused as jumps; no frame hash of the 300 changes,
// the same 437 pairs alert on the same frames, and one alert's time to loss of separation moves by
// under 4 ms and its separation by under 0.3 m. Old digest 59783b3e...4757.
// Re-recorded (approved by Connor Avila, 5 Dec 2026) for the 100 km conflict alert radius cap
// (OA-CA-004, was 20 km): one alert is gained, 0xa3ccf7 with 0xa588da from 62 s (frames 61 to 66,
// 6 frames differ in their alerts); no track row and no tracker counter changes, and 14 frame
// hashes differ (frames 52 to 65); the 300th frame's hash is unchanged. Old digest 8896586d...2d76.
// Re-recorded (approved by Connor Avila, 7 Dec 2026) for the reported-rate interval of the conflict alert
// (OA-CA-065): the 300th frame's hash is now 611deea3...6cd7 (was 35fe03eb...bd), the digest d8696273...038f
// (was 3efb8080...be97).
// Re-recorded (7 Dec 2026, OA-REG-102) for the 962 px default frame and the banner texts that carry the
// next step: the 300th frame's hash is now 21bd5b10...0048 (was 611deea3...6cd7). Checked by dumping
// all 300 frames on the base and on this change: the only differences are warning and notice text
// and the display counts of the wider scope (drawn, off_map, leader_lines, displayed,
// ownership_unknown_tracks, altitude_only_blocks, coasting, uncertain, symbol_only_targets, and the
// data blocks not placed); every track, alert, receipt and tracker counter is identical. The output
// digest is now 99c604e4...4e24 (was d8696273...038f).
// Re-recorded (8 Dec 2026, OA-DSP-149) for block placement: the 300th frame's hash is now 6e1c6d38...daf1 (was
// 86ef444b...b524). Checked by dumping all 300 frames on the base and on this change: the only differences are
// the frame hashes, the count in the `DATA BLOCK +n NOT PLACED` notice (it falls, and the notice is
// gone from 37 frames) and the count in the `MAP LABELS YIELDED` notice;
// every track, alert, receipt and counter is identical. The output digest is now db8b6531...2f66 (was 2ecd3b06...8924).
// Re-recorded (9 Dec 2026, row w2-62): the digest is now a4dc9682...b0 (was db8b6531...2f66) for the new ca_rate_outcomes and
// ca_rate_unknown_causes counters and the feed-interval coasting label (the flags' coasting bit); every alert and safety field is
// identical to main's, checked by dumping both runs, and the 300th frame hash is unchanged.
// Re-recorded (10 Dec 2026, OA-CA-077) for the aged reported vertical rate: the 300th frame's hash is now 359e8db1...df1d (was
// ee97de04...3ae3) and the digest ae2b62b1...fe62 (was 9f8aba77...d69c). Cut proof: with the rate's window back at 25 s and its
// growth at 500 ft/min each second, uncapped, both old values come back exactly (checked).
// Re-recorded (10 Dec 2026, OA-CA-076) for the 120 s hold and the 3 s display hold: the 300th frame's hash is now
// 5214bee2...820c (was 359e8db1...df1d) and the digest 5f8251a0...1b8c (was ae2b62b1...fe62). Two cuts, each checked.
// With the hold back at 3 s (`CA_ALERT_HOLD_NS`) both values of OA-CA-077 above come back exactly. With the hold of 120 s and
// `ca_alert_shown` always true, the frame hash is 476ed4ba...fbc5 and the digest 05dad355...cd73, so the display hold is what
// moves them to the new ones.
// Re-recorded again (10 Dec 2026, OA-CA-076): the output digest takes the frame text, which now prints `open_evicted: 0`
// (the eviction fix); it is now e4a560bf...c4fc, and without that line the digest is 5f8251a0...1b8c again. The frame hash is unchanged.
// Re-recorded (10 Dec 2026, row w3-03) for the final-monitor row of aircraft not monitored: 9 of the 300 frames now draw
// `FINAL NOT MONITORED STALE 1 UNCERTAIN 0 CAPACITY 0` under the heading, so those frame hashes differ and the output digest is now
// ec2a68e4...53f2 (was e4a560bf...c4fc). The 300th frame's hash is unchanged. Cut proof: with the counts handed to the strip as
// zero the old digest comes back exactly (checked).
// Re-recorded (10 Dec 2026, row w3-03) for the font's `!`: the 300th frame draws a `CA!` tag, which drew the crossed box until
// the font had the glyph, so its pixel hash is now ede7be02...680a (was 5214bee2...820c), and the output digest ebbd9542...b60e
// (was ec2a68e4...53f2). Cut proof: with the `!` glyph removed from `font.rs` both old values come back exactly (checked).
// Re-recorded (15 Dec 2026, OA-CA-078): the excerpt is bare ADS-B tracks with no flight plans, so the conflict alert leaves out
// the pairs of two aircraft on code 1200 (297 of the 300 frames count one or more), and the 300th frame draws what remains:
// its pixel hash is now 4c9e449f...0303 (was ede7be02...680a), and the output digest c82238a5...1159 (was ebbd9542...ab60e).
// Re-recorded (16 Dec 2026, OA-TRK-453): the frames' debug text, which the digest covers, now holds the flag a track carries
// while its speed is not known (the first reports of a position-only track). The 300th frame's hash is unchanged, and the
// digest is now 20b2c3b9...ae31 (was c82238a5...1159). The excerpt's ground reports also set the flag on the track they hold (OA-TRK-454), and a track that comes back after a gap carries it until measured again (OA-TRK-453).
// Re-recorded (17 Dec 2026) for the status-strip safety row 8 -> 10 px for legibility (OA-DIF-030), frame 1200 x 604: the 300th frame's hash is now 94ad6545...2c57 and the output digest
// 854033eb...c012. Checked by dumping all 300 frames on the base and on this change: the only differences are the frame hashes,
// the display counts of the wider scope (drawn, off_map, displayed, leader_lines, ownership_unknown_tracks, altitude_only_blocks,
// coasting, uncertain, shown) and the count in the `DATA BLOCK +n NOT PLACED` notice; every track, alert, receipt and counter is identical.
// Re-recorded (17 Dec 2026, OA-DSP-175) for the sound marks: the 300th frame draws a conflict alert that sounds, so the strip's data-block
// row now carries `SND` and the alert's mark; its hash is now 8443a47d...1dee (was 94ad6545...2c57) and the output digest 1a2d5cc4...54c4
// (was 854033eb...c012). Cut proof: with the marks not drawn both old values come back exactly (checked).
// Re-recorded (21 Dec 2026, OA-CA-087) for the range round the tracker's rate: the output digest is now 65c74993...25ce (was
// 1a2d5cc4...54c4); the 300th frame's hash is the same. Cut proof: with the range's bound at 5 ft/s (no range given) the
// old digest comes back exactly (checked).
// Re-recorded (22 Dec 2026, OA-CA-090, OA-DSP-181): the excerpt's preset is 3 NM by default, and a
// track is now held at 5 NM there unless it is eligible. The 300th frame's hash is now
// faf332b4...dbd3 (was 8443a47d...1dee) and the output digest 71cdb339...bccd (was 65c74993...25ce).
// Cut proof: with the default volume left out of the mode the old frame hash comes back; the digest
// then differs from the old one only in the conflict scan's counts of pairs (compared on frames 150
// and 300), which reaches 5 NM wherever the preset has a shorter minimum.
// Re-recorded (23 Dec 2026, OA-DSP-085, rows w4-21 and w2-54): a block in an alert keeps its rows, size and place in the off
// half of the flash, and a full one has shortened forms that end in a mark. The 300th frame's hash is now
// d0333561...7714 (was faf332b4...dbd3) and the output digest 94ed1334...f87f (was 71cdb339...bccd). Cut proof: with the off
// half's blank tag row and alert mark, those forms and their mark removed both old values come back exactly (checked).
// Re-recorded for session rules 10, a track holding its callsign: run 51974606022 passes with the old rules.
// The output digest again: without radar a move not yet confirmed drops the held callsign (OA-REG-085).
// With that drop taken out the value before it passes (run 52021806622).
// Re-recorded for OA-TRK-453: a track held on the ground carries the unknown-speed flag, which the frames' debug text
// holds; the 300th frame's hash is the same. With that rule taken out the old digest passes.
// REQ: OA-REG-061
#[test]
fn the_real_excerpt_frames_and_receipts_are_those_recorded_before_the_tables_were_sized() {
    let (frames, _) = real_excerpt_run();
    assert_eq!(frames.len(), 300);
    assert_eq!(
        oa_sha256::to_hex(&frames[299].surveillance.frame_sha256),
        "704da8f91f2cc00437412e77c4c3d43e1bdb0e192cdb804de927ee62f7233b8c"
    );
    assert_eq!(
        excerpt_output_digest(&frames),
        "6f60927da6c77c4f094614fdaec448d624aff0ed429b3be4ac9943e8928d04ca"
    );
}
