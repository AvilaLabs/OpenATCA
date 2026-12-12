//! `OLD nn`: a block says how old the newest measurement of its track is once that age reaches
//! 30 s, independently of the tracker's coast state (OA-DSP-099).

use super::*;

const QUIET_ADDRESS: u32 = 0x000abc;
const BUSY_ADDRESS: u32 = 0x000def;

/// One report of `address` at `receipt_ns`, `sequence` strictly increasing within a batch.
fn report_event(receipt_ns: i64, sequence: u32, address: u32, callsign: &str) -> NormalizedEvent {
    parse_event_line(&format!(
        "v1\t{receipt_ns}\t{receipt_ns}\t{sequence}\tSURVEILLANCE\t00000000000000000000000000000000\t{address:06x}\tZAU\tPOS\t410000000\t-870000000\t10000\t0\t0\t0\tCALLSIGN\t{callsign}\tACCURACY\t10000\t2000\t0\tOK"
    ))
    .expect("valid synthetic report")
}

/// The drawn tag rows after the quiet track reports at `quiet_seconds` only, while a second track
/// reports every second up to `until`. (A feed that goes wholly silent freezes the picture and
/// draws nothing, which is not what this tests.)
fn tag_rows_after(quiet_seconds: &[i64], until: i64) -> Vec<String> {
    let mut runtime = runtime_with_centre(*b"ZAU\0");
    for second in 1..=until {
        let receipt_ns = second * surveillance::SECOND_NS;
        let mut events = vec![report_event(receipt_ns, 1, BUSY_ADDRESS, "N999ZZ")];
        if quiet_seconds.contains(&second) {
            events.push(report_event(receipt_ns, 2, QUIET_ADDRESS, "N123AB"));
        }
        regional_step(
            &mut runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("one frame");
    }
    surveillance::surveillance_text_rows(&runtime.surveillance)
        .expect("runtime text rows")
        .into_iter()
        .map(|row| row.text)
        .filter(|text| oa_display::core::traffic::is_tag_line(text))
        .collect()
}

fn shows(rows: &[String], word: &str) -> bool {
    rows.iter().any(|row| row.split(' ').any(|w| w == word))
}

const FOUR_SECONDS: [i64; 4] = [1, 2, 3, 4];

// The quiet track's last report is at 4 s: at 33 s its age is 29 s and no mark shows; at 34 s it
// is exactly 30 s and its block reads `OLD 30`, after any `CST`. The busy track never has one.
// REQ: OA-DSP-099
#[test]
fn a_track_silent_for_thirty_seconds_shows_old_and_its_age() {
    let before = tag_rows_after(&FOUR_SECONDS, 33);
    assert!(
        !shows(&before, "OLD") && !shows(&before, "OLD?"),
        "{before:?}"
    );
    let at = tag_rows_after(&FOUR_SECONDS, 34);
    assert_eq!(
        at.iter().filter(|row| row.ends_with("OLD 30")).count(),
        1,
        "{at:?}"
    );
    assert_eq!(
        at.iter()
            .filter(|row| shows(&[(*row).clone()], "OLD"))
            .count(),
        1
    );
    assert!(!shows(&at, "OLD?"), "{at:?}");
}

// Tracks that keep reporting never show the mark.
// REQ: OA-DSP-099
#[test]
fn tracks_that_keep_reporting_never_show_old() {
    let all: Vec<i64> = (1..=40).collect();
    let rows = tag_rows_after(&all, 40);
    assert!(!shows(&rows, "OLD") && !shows(&rows, "OLD?"), "{rows:?}");
}

// ---- the mark does not touch conflict alert ----

const S: i64 = 1_000_000_000;
/// Two co-located pairs: (0, 1) and (2, 3).
const PAIR_TRACKS: [u32; 4] = [0, 1, 2, 3];

fn pair_runtime() -> RegionalRuntime {
    let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
    profile.surveillance.max_tracks = 4;
    profile.surveillance.max_candidate_pairs = 6;
    profile.surveillance.max_open_alerts = 4;
    profile.max_flights = 4;
    let model = synthetic_model().expect("public synthetic adaptation");
    let snapshot = oa_airspace::core::snapshot::encode(&model).expect("encode synthetic model");
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 90.0,
    };
    regional_new_with_profile(model, oa_sha256::sha256(&snapshot), *b"ZAU1", cfg, profile)
        .expect("four-track runtime")
}

/// A stationary report of aircraft `k` at 20,000 ft; aircraft 2p and 2p+1 stand together.
fn pair_report(runtime: &RegionalRuntime, second: i64, k: u32) -> NormalizedEvent {
    let time_ns = second * S;
    NormalizedEvent {
        receipt_ns: time_ns,
        input_receipt_ns: time_ns,
        source_ns: time_ns,
        sequence: u64::try_from(second).unwrap() * 100 + u64::from(k),
        source_message_id: None,
        source: SourceKind::Surveillance,
        identity: Identity {
            flight_gufi: 0,
            aircraft_address: 0x00ac_0000 + k,
        },
        centre: runtime.centre,
        kind: EventKind::Position {
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000 + 5_000_000 * i32::try_from(k / 2).unwrap(),
            altitude_ft: Some(20_000),
            east_mmps: 0,
            north_mmps: 0,
            vertical_rate_fpm: Some(0),
            track_callsign: None,
            accuracy: crate::input::PositionAccuracy::FIXED_10M,
            squawk: None,
        },
    }
}

/// Aircraft 1 reports through 5 s and then falls silent while it coasts; the others report every
/// second to 40 s. Everything the conflict alert produces, and the drawn text rows, per frame.
fn run_pairs(meas_old_ns: Option<i64>) -> Vec<(String, Vec<String>, usize)> {
    let mut runtime = pair_runtime();
    if let Some(ns) = meas_old_ns {
        surveillance::surveillance_set_meas_old_ns_for_test(&mut runtime.surveillance, ns);
    }
    let mut out = Vec::new();
    for second in 1..=40 {
        let events = PAIR_TRACKS
            .iter()
            .filter(|&&k| !(k == 1 && second > 5))
            .map(|&k| pair_report(&runtime, second, k))
            .collect();
        let frame = regional_step(
            &mut runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: second * S,
                source_clock_regressions: 0,
                events,
            },
        )
        .expect("frame");
        let s = &frame.surveillance;
        let ca = format!(
            "{:?}|{:?}|{:?}|{:?}|{}|{:?}|{:?}|{}|{}|{}",
            s.ca_open,
            s.ca_closed,
            s.ca_altitude_lost,
            s.ca_suppressed,
            s.ca_suppressed_overflow,
            s.ca_stats,
            s.ca_product,
            s.ca_work_short,
            s.ca_input_short,
            surveillance::surveillance_ca_net_state_for_test(&runtime.surveillance, second * S),
        );
        let state = format!("{ca}|{:?}|{:?}|{:?}", s.tracks, s.flags, s.track_loss);
        let rows = surveillance::surveillance_text_rows(&runtime.surveillance)
            .expect("runtime text rows")
            .into_iter()
            .map(|row| row.text)
            .collect();
        out.push((
            oa_sha256::to_hex(&oa_sha256::sha256(state.as_bytes())),
            rows,
            s.ca_open.len(),
        ));
    }
    out
}

/// `row` without an `OLD nn` mark; `None` when nothing else is left of it.
fn without_old(row: &str) -> Option<String> {
    let mut words = Vec::new();
    let mut skip = false;
    for word in row.split(' ') {
        if skip {
            skip = false;
        } else if word == "OLD" {
            skip = true;
        } else {
            words.push(word);
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

// One of a conflict pair goes 35 s without a measurement while it coasts. With the mark on and
// with a boundary it can never reach: the alerts, the net state, the tracks and the tracker's
// flags are identical in every frame, and the frames differ only by the `OLD` tag.
// REQ: OA-DSP-099
#[test]
fn the_old_mark_changes_nothing_in_conflict_alert_and_only_the_tag_in_the_frame() {
    let marked = run_pairs(None);
    let never = run_pairs(Some(i64::MAX));
    assert_eq!(marked.len(), never.len());
    for (second, (a, b)) in (1..).zip(marked.iter().zip(&never)) {
        assert_eq!(a.0, b.0, "conflict alert state at {second} s");
        let strip = |rows: &[String]| -> Vec<String> {
            rows.iter().filter_map(|r| without_old(r)).collect()
        };
        assert_eq!(strip(&a.1), strip(&b.1), "frame at {second} s");
    }
    let last = |frames: &[(String, Vec<String>, usize)]| frames.last().unwrap().1.clone();
    assert!(
        last(&marked).iter().any(|row| row.ends_with("OLD 35")),
        "{:?}",
        last(&marked)
    );
    assert!(
        marked.last().unwrap().2 > 0 && never.last().unwrap().2 > 0,
        "the pair is still in conflict while one track coasts"
    );
    assert!(!last(&never).iter().any(|row| row.contains("OLD")));
}
