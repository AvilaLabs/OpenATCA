//! The Mode C intruder alert config through the CLI path to a file (OA-DSP-134): off, a run is the
//! run it was; on, every byte of the run's evidence is the same, and so is every file that holds no
//! picture; the pictures differ by the intruder pair the display lists and connects (OA-DIF-015), and
//! the run's settings name the config. The alerts and
//! their reasons are in the unit tests of `mci_session`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::cli::synthetic_model;
use oa_regional_session::cli::{
    run_session_with_radar, ModelSource, MsawSource, RegionalCliProfile, RegionalSessionOptions,
    SessionInput,
};
use oa_regional_session::input_log_file::evidence_path;
use oa_regional_session::mci_session::MciFrame;
use oa_regional_session::mci_session::{parse_config, MciConfig};
use oa_regional_session::runtime::{
    regional_enable_mci, regional_mci_frame, regional_new, regional_select_automation_mode,
    regional_step, RegionalAutomationMode, RegionalFrame,
};
use oa_regional_session::surveillance::SurveillanceConfig;
use oa_regional_session::{parse_event_line, ReceiptBatch};
use oa_terminal_aids::mci::Reason;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const FILE: &str = "look_ahead_s 60
base_ft 0
horizontal_m 5000
vertical_ft 1000
";

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-mci-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn options(mci: Option<MciConfig>) -> RegionalSessionOptions {
    RegionalSessionOptions {
        profile: RegionalCliProfile::Default,
        recorded_hour: None,
        review_view: None,
        display: Default::default(),
        route_conform: None,
        crda: None,
        mci,
        sua: None,
        wake: None,
        separation: None,
        code_bank: None,
    }
}

fn rows() -> String {
    let mut text = String::from("OA-RS\t1\n");
    let mut n = 0;
    for second in 1..=6 {
        let t = second * SECOND;
        // Two aircraft 556 m apart; the first has a flight plan, the second has none.
        for (gufi, address, lat) in [(1, "ABC101", 413000000), (2, "ABC102", 413050000)] {
            n += 1;
            text.push_str(&format!(
                "v1\t{t}\t{t}\t{n}\tSURVEILLANCE\t{:032X}\t{address}\tZAU1\tPOS\t{lat}\t-859958000\t10000\t0\t0\t0\tCALLSIGN\t{address}\n",
                0
            ));
            let _ = gufi;
        }
        if second != 1 {
            continue;
        }
        for body in [
            "FLIGHT\tPLAN\tPLAN00000001\t2",
            "FLIGHT\tADDRESS",
            "FLIGHT\tIDENTITY_PARTIAL\tABC101\t-\t-",
            "FLIGHT\tASSIGNED\t12000",
            "FLIGHT\tOWNER\tSECTOR1",
        ] {
            n += 1;
            text.push_str(&format!(
                "v1\t{t}\t{t}\t{n}\tFLIGHT\t{:032X}\tABC101\tZAU1\t{body}\n",
                1
            ));
        }
    }
    text
}

fn run(dir: &Path, mci: Option<MciConfig>) -> PathBuf {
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
        options(mci),
        None,
    )
    .expect("logged session runs");
    log
}

// With the config, the run's evidence is that of the run without it, and so is every file that
// does not hold a picture, byte for byte (the input log itself carries wall-clock stamps, so it is
// not compared); only the settings differ, by the config's lines. The pictures differ by the
// intruder pair the display lists and connects (OA-DIF-015): the frame files, and the journal
// rows that carry their digests.
// REQ: OA-DSP-134
#[test]
fn a_run_with_the_config_is_the_run_without_it_and_the_settings_name_the_config() {
    let (on_dir, off_dir) = (temp("on"), temp("off"));
    let c = parse_config(FILE.as_bytes()).unwrap();
    let on = run(&on_dir, Some(c));
    let off = run(&off_dir, None);
    // The evidence names each frame by the digest of its picture, which the pair changes.
    let without_digests = |path: PathBuf| {
        String::from_utf8(oa_sealed::read(path).unwrap())
            .unwrap()
            .lines()
            .map(|line| match line.split_once("\tframe\t") {
                Some((row, rest)) => {
                    format!("{row}\tframe\t{}", rest.split('\t').next().unwrap_or(""))
                }
                None => line.to_owned(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        without_digests(evidence_path(&on)),
        without_digests(evidence_path(&off))
    );
    let mut compared = 0;
    let mut pictures_differ = 0;
    for entry in std::fs::read_dir(off_dir.join("out")).unwrap() {
        let name = entry.unwrap().file_name();
        if name == "settings.tsv" || name == "manifest.tsv" || name == "COMPLETE" {
            continue;
        }
        let path = off_dir.join("out").join(&name);
        if path.is_file() {
            let same = oa_sealed::read(&path).unwrap()
                == oa_sealed::read(on_dir.join("out").join(&name)).unwrap();
            let picture = name.to_string_lossy().starts_with("frame")
                || name.to_string_lossy().contains("journal");
            if picture {
                pictures_differ += usize::from(!same);
            } else {
                assert!(same, "{name:?}");
                compared += 1;
            }
        }
    }
    assert!(pictures_differ > 0, "the pair is drawn");
    assert!(compared >= 1, "{compared} files compared");
    let settings =
        String::from_utf8(oa_sealed::read(on_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(settings.contains(&format!(
        "mci_config_sha256\t{}\nmci_look_ahead_s\t60\nmci_base_ft\t0 (pressure altitude)\nmci_horizontal_m\t5000\nmci_vertical_ft\t1000\n",
        oa_sha256::to_hex(&c.sha256())
    )));
    let off_settings =
        String::from_utf8(oa_sealed::read(off_dir.join("out").join("settings.tsv")).unwrap())
            .unwrap();
    assert!(!off_settings.contains("mci"));
    let _ = std::fs::remove_dir_all(&on_dir);
    let _ = std::fs::remove_dir_all(&off_dir);
}

fn runtime(mci: bool) -> oa_regional_session::runtime::RegionalRuntime {
    let model = synthetic_model().unwrap();
    let bytes = oa_airspace::core::snapshot::encode(&model).unwrap();
    let mut runtime = regional_new(
        model,
        oa_sha256::sha256(&bytes),
        *b"ZAU1",
        SurveillanceConfig {
            centre_lat_e7: 413000000,
            centre_lon_e7: -860000000,
            range_nm: 180.0,
        },
    )
    .unwrap();
    if mci {
        regional_enable_mci(&mut runtime, &parse_config(FILE.as_bytes()).unwrap()).unwrap();
    }
    runtime
}

/// One flight: the GUFI, the aircraft address, the reporting centre and its plan lines in order.
type FlightRow<'a> = (u128, u32, &'a str, &'a [&'a str]);

const ACTIVE: &str = "FLIGHT\tPLAN\tPLAN00000001\t2";
const PROPOSED: &str = "FLIGHT\tPLAN\tPLAN00000001\t1";
const DEPART: &str = "FLIGHT\tDEPART";
const COMPLETE: &str = "FLIGHT\tCOMPLETE";
const CANCEL: &str = "FLIGHT\tCANCEL";

/// One aircraft, `ABC101`, flying nowhere, with a nearby untracked aircraft; the flights are the
/// caller's. Returns the last frame of the alert (`None` without it) and every frame of the six,
/// for a run to be compared with another.
fn drive(
    flight_rows: &[FlightRow],
    address: u32,
    mode: RegionalAutomationMode,
    mci: bool,
) -> (Option<MciFrame>, Vec<RegionalFrame>) {
    let mut runtime = runtime(mci);
    regional_select_automation_mode(&mut runtime, mode).unwrap();
    let event =
        |t: i64, n: u64, source: &str, gufi: u128, address: u32, centre: &str, body: &str| {
            parse_event_line(&format!(
                "v1\t{t}\t{t}\t{n}\t{source}\t{gufi:032X}\t{address:06X}\t{centre}\t{body}"
            ))
            .unwrap()
        };
    let (mut surveillance, mut flights) = (0, 0);
    let mut frames = Vec::new();
    for second in 1..=6 {
        let t = second * SECOND;
        let mut events = Vec::new();
        for (a, lat, name) in [
            (address, 413000000, "ABC101"),
            (0xabc102, 413050000, "ABC102"),
        ] {
            surveillance += 1;
            events.push(event(
                t,
                surveillance,
                "SURVEILLANCE",
                0,
                a,
                "ZAU1",
                &format!("POS\t{lat}\t-859958000\t10000\t0\t0\t0\tCALLSIGN\t{name}"),
            ));
        }
        // Each plan line of a flight is a second after the one before it, and a flight starts a
        // second after the one before it, so no two operations on a flight share a stamp.
        for (k, (gufi, flight_address, centre, plan_bodies)) in flight_rows.iter().enumerate() {
            let rest = [
                "FLIGHT\tADDRESS",
                "FLIGHT\tIDENTITY_PARTIAL\tABC101\t-\t-",
                "FLIGHT\tASSIGNED\t12000",
                "FLIGHT\tOWNER\tSECTOR1",
            ];
            for (i, body) in plan_bodies.iter().enumerate() {
                if usize::try_from(second).unwrap() != 1 + k + i {
                    continue;
                }
                let more = if i == 0 { &rest[..] } else { &[] };
                for body in std::iter::once(body).chain(more.iter()) {
                    flights += 1;
                    events.push(event(
                        t,
                        flights,
                        "FLIGHT",
                        *gufi,
                        *flight_address,
                        centre,
                        body,
                    ));
                }
            }
        }
        let frame = regional_step(
            &mut runtime,
            &ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: t,
                source_clock_regressions: 0,
                events,
            },
        )
        .unwrap();
        frames.push(frame);
    }
    (regional_mci_frame(&runtime).cloned(), frames)
}

/// The alert's last frame for one aircraft whose flights are at the centre `ZAU1`.
fn controlled_after(
    flight_rows: &[(u128, u32, &[&str])],
    address: u32,
    mode: RegionalAutomationMode,
) -> MciFrame {
    let rows: Vec<FlightRow> = flight_rows
        .iter()
        .map(|(gufi, a, bodies)| (*gufi, *a, "ZAU1", *bodies))
        .collect();
    drive(&rows, address, mode, true).0.unwrap()
}

fn counts(frame: &MciFrame) -> (u64, u64) {
    (frame.controlled.total(), frame.untracked.total())
}

// The alert's controlled aircraft are those the flight table finds: an address a plan names as
// active or departed in this centre's own view. A proposed, cancelled, completed or empty plan, an
// anonymous address and a plan not keyed by a GUFI name none; a plan ended beside a flying one
// does not make the address ambiguous; two flying plans make it ambiguous, and the track stays
// controlled (its intruders are alerted) and is counted AmbiguousFlight. The alert reads the
// tracks in every automation mode.
// REQ: OA-DSP-134
#[test]
fn controlled_is_the_flight_tables_association_and_not_every_retained_row() {
    let mode = RegionalAutomationMode::Surveillance;
    let live = controlled_after(&[(1, 0xabc101, &[ACTIVE])], 0xabc101, mode);
    assert_eq!(
        counts(&live),
        (1, 1),
        "a live plan makes the track controlled"
    );
    assert_eq!(live.alerts.len(), 1, "and the pair alerts");
    assert_eq!(live.controlled.inside, 1);
    // No plan at all names none: the none state.
    let none = controlled_after(&[], 0xabc101, mode);
    assert_eq!(counts(&none), (0, 2));
    assert_eq!(none.alerts.len(), 0);
    let plan_zero = "FLIGHT\tPLAN\tPLAN00000001\t0";
    for (bodies, why) in [
        (&[plan_zero][..], "an empty plan"),
        (
            &[PROPOSED][..],
            "a proposed plan: the aircraft is on the ground",
        ),
        (&[ACTIVE, COMPLETE][..], "a completed plan"),
        (&[ACTIVE, DEPART, COMPLETE][..], "a completed departed plan"),
        (&[ACTIVE, CANCEL][..], "a cancelled plan"),
    ] {
        let ended = controlled_after(&[(1, 0xabc101, bodies)], 0xabc101, mode);
        assert_eq!(counts(&ended), (0, 2), "{why} names no controlled track");
        assert_eq!(ended.alerts.len(), 0, "{why}");
    }
    let departed = controlled_after(&[(1, 0xabc101, &[ACTIVE, DEPART])], 0xabc101, mode);
    assert_eq!(counts(&departed), (1, 1), "a departed plan controls");
    assert_eq!(departed.alerts.len(), 1);
    let completed_and_active = controlled_after(
        &[(1, 0xabc101, &[ACTIVE, COMPLETE]), (2, 0xabc101, &[ACTIVE])],
        0xabc101,
        mode,
    );
    assert_eq!(counts(&completed_and_active), (1, 1));
    assert_eq!(
        completed_and_active.alerts.len(),
        1,
        "the second leg's flight is controlled"
    );
    // A proposed plan beside an active one is one controlling plan, not two.
    let proposed_and_active = controlled_after(
        &[(1, 0xabc101, &[PROPOSED]), (2, 0xabc101, &[ACTIVE])],
        0xabc101,
        mode,
    );
    assert_eq!(
        proposed_and_active
            .controlled
            .count(Reason::AmbiguousFlight),
        0
    );
    assert_eq!(proposed_and_active.controlled.inside, 1);
    // Two controlling plans (active and departed) on one address: still controlled, so its
    // intruder is alerted, and counted ambiguous in place of its own outcome.
    let two = controlled_after(
        &[(1, 0xabc101, &[ACTIVE]), (2, 0xabc101, &[ACTIVE, DEPART])],
        0xabc101,
        mode,
    );
    assert_eq!(counts(&two), (1, 1));
    assert_eq!(two.controlled.count(Reason::AmbiguousFlight), 1);
    assert_eq!(two.controlled.inside, 0);
    assert_eq!(two.untracked.inside, 1);
    assert_eq!(two.alerts.len(), 1, "its intruder is alerted");
}

// The anonymous address is above 24 bits: the highest 24-bit address is an aircraft, the next one
// up is not.
// REQ: OA-DSP-134
#[test]
fn the_anonymous_boundary_is_between_ffffff_and_1000000() {
    let mode = RegionalAutomationMode::Surveillance;
    let top = controlled_after(&[(1, 0xff_ffff, &[ACTIVE])], 0xff_ffff, mode);
    assert_eq!(counts(&top), (1, 1), "0xFFFFFF names an aircraft");
    let anonymous = controlled_after(&[(1, 0x100_0000, &[ACTIVE])], 0x100_0000, mode);
    assert_eq!(counts(&anonymous), (0, 2), "0x1000000 names none");
}

// The flight table keeps one view per reporting centre: a flight handed off from this centre has
// this centre's view completed and the next centre's active, and is not ours. The reverse, ours
// active with another centre's view completed, is.
// REQ: OA-DSP-134
#[test]
fn only_this_centres_own_view_controls() {
    let mode = RegionalAutomationMode::Surveillance;
    let handed_off: [FlightRow; 3] = [
        (1, 0xabc101, "ZAU1", &[ACTIVE]),
        (1, 0xabc101, "ZMP1", &[ACTIVE]),
        (1, 0xabc101, "ZAU1", &[COMPLETE]),
    ];
    let frame = drive(&handed_off, 0xabc101, mode, true).0.unwrap();
    assert_eq!(counts(&frame), (0, 2), "ours completed, theirs active");
    assert_eq!(frame.alerts.len(), 0);
    let received: [FlightRow; 3] = [
        (1, 0xabc101, "ZMP1", &[ACTIVE]),
        (1, 0xabc101, "ZAU1", &[ACTIVE]),
        (1, 0xabc101, "ZMP1", &[COMPLETE]),
    ];
    let frame = drive(&received, 0xabc101, mode, true).0.unwrap();
    assert_eq!(counts(&frame), (1, 1), "ours active, theirs completed");
    // A flight only another centre holds is not ours.
    let theirs: [FlightRow; 1] = [(1, 0xabc101, "ZMP1", &[ACTIVE])];
    let frame = drive(&theirs, 0xabc101, mode, true).0.unwrap();
    assert_eq!(counts(&frame), (0, 2));
}

// The alert reads the tracks in a lowered mode too, with the same pair alerting as in the full
// mode, the product available in both (the alert is not off for want of rows), and every frame the
// run gives is the run's without the alert but for the picture, which lists the pair.
// REQ: OA-DSP-134
#[test]
fn the_alert_reads_the_tracks_with_the_automation_mode_lowered() {
    let rows: [FlightRow; 1] = [(1, 0xabc101, "ZAU1", &[ACTIVE])];
    let (high, high_frames) = drive(&rows, 0xabc101, RegionalAutomationMode::Surveillance, true);
    let (low, low_frames) = drive(
        &rows,
        0xabc101,
        RegionalAutomationMode::FlightDataOnly,
        true,
    );
    let (high, low) = (high.unwrap(), low.unwrap());
    assert_eq!(high.alerts.len(), 1);
    assert!(!high.tracks_unavailable && !low.tracks_unavailable);
    assert_eq!(low, high, "the same pair alerts with surveillance withheld");
    for mode in [
        RegionalAutomationMode::Surveillance,
        RegionalAutomationMode::FlightDataOnly,
    ] {
        let (_, on) = drive(&rows, 0xabc101, mode, true);
        let (off_frame, off) = drive(&rows, 0xabc101, mode, false);
        assert!(off_frame.is_none());
        assert_eq!(on.len(), 6);
        // The analysis is the frame's without the alert; the picture differs by the pair the
        // display lists and connects (OA-DIF-015), so its digest is set aside.
        let masked = |frames: &[oa_regional_session::runtime::RegionalFrame]| {
            frames
                .iter()
                .cloned()
                .map(|mut f| {
                    f.surveillance.frame_sha256 = [0; 32];
                    f
                })
                .collect::<Vec<_>>()
        };
        assert!(
            masked(&on) == masked(&off),
            "every frame in {mode:?} is the frame without the alert, but for its picture"
        );
    }
    assert!(high_frames != low_frames, "the two modes do differ");
}
