//! The reference display passes the kit on the committed scenarios, the committed scenarios are a
//! fresh recording, and they cover what the design lists (OA-DIF-020 to OA-DIF-022).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_display_kit::{evaluate, load_dir, play, render, DisplayUnderTest, Reply, Status, Step};
use oa_display_kit_reference::{record::record, reference_display, ReferenceDisplay};
use std::path::PathBuf;

fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/kit")
}

// REQ: OA-DIF-021
#[test]
fn the_committed_scenarios_are_a_fresh_recording_and_stay_under_two_megabytes() {
    let files = record().unwrap();
    let mut total = 0usize;
    for (name, text) in &files {
        let on_disk = std::fs::read_to_string(committed().join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}; run oa-display-kit-record"));
        assert!(
            on_disk == *text,
            "{name} is not a fresh recording; run oa-display-kit-record"
        );
        total += text.len();
    }
    // Nothing else is committed beside the recording.
    let committed_files = std::fs::read_dir(committed()).unwrap().count();
    assert_eq!(committed_files, files.len());
    assert!(total < 2 * 1024 * 1024, "{total} bytes");
    // Recording twice gives the same bytes.
    assert_eq!(record().unwrap(), files);
}

/// The scenarios of the kit, in the order of the directory.
const SCENARIOS: [&str; 33] = [
    "aural_conflict",
    "aural_diverging",
    "aural_emergency_acknowledged",
    "aural_emergency_adsb",
    "aural_emergency_codes",
    "aural_intruder_suppressed",
    "aural_terrain_and_intruder",
    "conflict_mixed",
    "crowded",
    "degraded",
    "emergency_7700_then_mark",
    "emergency_details_handoff",
    "emergency_mark_end_squawking",
    "emergency_mark_no_code",
    "emergency_mark_then_7700",
    "emergency_mark_track_lost",
    "entry_round_trip",
    "missing_entry_records",
    "mode_c_intruder",
    "os_faults",
    "power_shed",
    "quiet",
    "sector_list",
    "silence_after_first_frame",
    "silence_frame_limit",
    "silence_short_gap",
    "silence_stated",
    "statuses",
    "switch_answers",
    "switch_over",
    "terrain",
    "track_control_round_trip",
    "unknown_required_section",
];

// REQ: OA-DIF-021, OA-DIF-034, OA-DIF-039
#[test]
fn the_scenarios_exercise_what_the_design_lists() {
    let scenarios = load_dir(&committed()).unwrap();
    let names: Vec<&str> = scenarios.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, SCENARIOS);
    let frames = |name: &str| -> Vec<(dif::PresentationFrame, bool, bool)> {
        scenarios
            .iter()
            .filter(|s| s.name == name)
            .flat_map(|s| s.steps.iter())
            .filter_map(|step| match step {
                Step::Frame {
                    bytes,
                    answers_entry,
                    refused_version,
                    ..
                } => Some((
                    dif::decode(bytes).map(|(f, _)| f).unwrap_or_default(),
                    *answers_entry,
                    *refused_version,
                )),
                Step::Enter(_) | Step::Wait(_) => None,
            })
            .collect()
    };
    // A quiet frame: traffic and nothing required.
    for (f, ..) in frames("quiet") {
        assert!(!f.tracks.is_empty());
        assert!(f.alerts.is_empty() && f.statuses.is_empty() && f.entries.is_empty());
    }
    // Conflict alerts past the rows of the list, at every grade.
    for (f, ..) in frames("conflict_mixed") {
        assert!(f.alerts.len() > 8);
        for grade in 1..=3 {
            assert!(f.alerts.iter().any(|a| a.grade == grade), "grade {grade}");
        }
        assert!(f.alerts.iter().all(|a| a.net == dif::NET_CONFLICT_ALERT));
    }
    // Mode C intruder pairs, and terrain alerts at both marks.
    for (f, ..) in frames("mode_c_intruder") {
        assert!(
            f.alerts
                .iter()
                .filter(|a| a.net == dif::NET_MODE_C_INTRUDER)
                .count()
                >= 2
        );
    }
    for (f, ..) in frames("terrain") {
        assert!(f.alerts.iter().any(|a| a.state == dif::MARK_WARNING));
        assert!(f.alerts.iter().any(|a| a.state == dif::MARK_CAUTION));
    }
    // Every failure status, kinds 20 to 22 among them, as a required status of some frame, and the
    // one status that is not required, which no report names.
    let mut kinds: Vec<u8> = frames("statuses")
        .iter()
        .flat_map(|(f, ..)| f.statuses.iter())
        .filter(|s| s.flags & dif::FLAG_REQUIRED != 0)
        .map(|s| s.kind)
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    let wanted: Vec<u8> = (1..=18).chain(20..=22).collect();
    assert_eq!(kinds, wanted);
    assert!(frames("statuses")
        .iter()
        .flat_map(|(f, ..)| f.statuses.iter())
        .any(|s| s.kind == dif::STATUS_ISR && s.flags == 0));
    // The entry round trip: one request, and three frames whose entry results answer it, in the
    // states recording, recording late and accepted.
    let scenario = scenarios
        .iter()
        .find(|s| s.name == "entry_round_trip")
        .unwrap();
    assert_eq!(
        scenario
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Enter(_)))
            .count(),
        1
    );
    let states: Vec<u8> = frames("entry_round_trip")
        .iter()
        .filter(|(_, answers, _)| *answers)
        .flat_map(|(f, ..)| f.entries.iter().map(|e| e.state))
        .collect();
    assert_eq!(
        states,
        [
            dif::ENTRY_RECORDING,
            dif::ENTRY_RECORDING_LATE,
            dif::ENTRY_ACCEPTED
        ]
    );
    // A track entry: one request, answered by recording and then by a refusal.
    let states: Vec<u8> = frames("track_control_round_trip")
        .iter()
        .filter(|(_, answers, _)| *answers)
        .flat_map(|(f, ..)| f.entries.iter().map(|e| e.state))
        .collect();
    assert_eq!(states, [dif::ENTRY_RECORDING, dif::ENTRY_REFUSED]);
    // An unknown required section: one frame the version rule refuses, and one with an unknown
    // section that is not required, which is drawn.
    let unknown = frames("unknown_required_section");
    assert_eq!(unknown.len(), 2);
    assert!(!unknown[0].2 && unknown[0].0.tracks.len() > 1);
    assert!(unknown[1].2 && unknown[1].0 == dif::PresentationFrame::default());
    // The degraded states, as the session published them: nothing standing, the flight feed lost,
    // the other feeds lost, nothing, the track feed lost, the track feed back, a radar up, the radar
    // lost, the radar back, the raw picture.
    let degraded = frames("degraded");
    let stands = |at: usize, kind: u8, subject: u8| {
        degraded[at]
            .0
            .statuses
            .iter()
            .any(|s| s.kind == kind && s.subject == subject && s.flags == dif::FLAG_REQUIRED)
    };
    assert_eq!(degraded.len(), 10);
    for quiet in [0, 3, 5, 6, 8] {
        assert!(
            !degraded[quiet].0.statuses.iter().any(|s| matches!(
                s.kind,
                dif::STATUS_FEED
                    | dif::STATUS_FLIGHT_DATA_LOST
                    | dif::STATUS_SURVEILLANCE_LOST
                    | dif::STATUS_RAW_FALLBACK
            )),
            "frame {quiet}"
        );
    }
    assert!(stands(1, dif::STATUS_FLIGHT_DATA_LOST, 1));
    for feed in 2..=4 {
        assert!(stands(2, dif::STATUS_FEED, feed), "feed {feed}");
    }
    assert!(stands(4, dif::STATUS_FEED, 0) && stands(4, dif::STATUS_SURVEILLANCE_LOST, 0));
    assert!(stands(7, dif::STATUS_FEED, 5));
    assert!(degraded[7]
        .0
        .statuses
        .iter()
        .any(|s| s.kind == dif::STATUS_FEED
            && s.subject == 5
            && s.text.as_str() == "FEED ORDRDR LOST - REPORT TO TECHNICIAN, AGE 5.0S"));
    assert!(stands(9, dif::STATUS_RAW_FALLBACK, 0));
    // The recorded scenes are synthetic: the dense scene of the scale test.
    assert!(!frames("quiet")[0].0.tracks.is_empty());
}

// REQ: OA-DIF-042
#[test]
fn the_os_faults_scenario_stands_each_host_fault_with_its_words_and_message() {
    // The host faults (kind 24): clear, the restart, the clock step forward, the late frames, the
    // clock step back with the lateness cleared, and every notice lapsed.
    let scenarios = load_dir(&committed()).unwrap();
    let host: Vec<dif::PresentationFrame> = scenarios
        .iter()
        .filter(|s| s.name == "os_faults")
        .flat_map(|s| s.steps.iter())
        .filter_map(|step| match step {
            Step::Frame { bytes, .. } => dif::decode(bytes).ok().map(|(f, _)| f),
            Step::Enter(_) | Step::Wait(_) => None,
        })
        .collect();
    let standing = |at: usize| {
        host[at]
            .statuses
            .iter()
            .filter(|s| s.kind == dif::STATUS_HOST_FAULT && s.flags == dif::FLAG_REQUIRED)
            .map(|s| s.subject)
            .collect::<Vec<_>>()
    };
    assert_eq!(host.len(), 6);
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(standing),
        [
            vec![],
            vec![0],
            vec![0, 1],
            vec![0, 1, 2],
            vec![0, 1],
            vec![]
        ]
    );
    let words = |at: usize, subject: u8| {
        host[at]
            .statuses
            .iter()
            .find(|s| s.kind == dif::STATUS_HOST_FAULT && s.subject == subject)
            .map(|s| (s.text.as_str().to_owned(), s.msg))
            .unwrap()
    };
    assert_eq!(
        words(1, 0),
        (
            "ENGINE RESTARTED - PICTURE ABSENT 12.3 S - REPORT TO TECHNICIAN".to_owned(),
            700
        )
    );
    assert_eq!(
        words(2, 1).0,
        "HOST CLOCK STEPPED FORWARD 3600.0 S - LOG TIMES NOT RELIABLE - REPORT TO TECHNICIAN"
    );
    assert_eq!(words(2, 1).1, 701);
    assert_eq!(
        words(3, 2),
        ("PICTURE LATE 400 MS - REPORT TO TECHNICIAN".to_owned(), 702)
    );
    assert!(words(4, 1)
        .0
        .starts_with("HOST CLOCK STEPPED BACK 7200.0 S"));
}

// REQ: OA-DIF-051
#[test]
fn the_power_shed_scenario_stands_each_state_of_the_shed_with_its_words_and_message() {
    // The shed work (kind 25): clear, on battery with 45 minutes, with under one, with no figure,
    // mains back, the late notice standing for four frames (the status from the fourth), and the
    // notice cleared with the probe back.
    let scenarios = load_dir(&committed()).unwrap();
    let frames: Vec<dif::PresentationFrame> = scenarios
        .iter()
        .filter(|s| s.name == "power_shed")
        .flat_map(|s| s.steps.iter())
        .filter_map(|step| match step {
            Step::Frame { bytes, .. } => dif::decode(bytes).ok().map(|(f, _)| f),
            Step::Enter(_) | Step::Wait(_) => None,
        })
        .collect();
    assert_eq!(frames.len(), 9);
    let words = |at: usize| {
        frames[at]
            .statuses
            .iter()
            .find(|s| s.kind == dif::STATUS_SHED && s.flags == dif::FLAG_REQUIRED)
            .map(|s| (s.subject, s.text.as_str().to_owned(), s.msg))
    };
    assert_eq!(words(0), None);
    assert_eq!(
        words(1),
        Some((
            0,
            "ON BATTERY 45 MIN, SHED: STATS ADSB QUAR PROBE".to_owned(),
            743
        ))
    );
    assert_eq!(words(2).unwrap().2, 746);
    assert_eq!(words(3).unwrap().2, 744);
    // The late frames: nothing said while only the ranks no controller sees are shed.
    for at in 4..7 {
        assert_eq!(words(at), None, "frame {at}");
    }
    assert_eq!(words(7), Some((1, "SHED: PROBE".to_owned(), 745)));
    assert_eq!(words(8), None);
}

// Derivation: the two frames of the scenario state one missing record and then two, each required,
// with the next step in the text and the message number of docs/operations/messages.toml.
// REQ: OA-AUDIT-018, OA-DIF-021
#[test]
fn the_missing_entry_records_are_a_required_status_with_its_next_step() {
    let scenarios = load_dir(&committed()).unwrap();
    let said: Vec<(String, u16, u8, u8)> = scenarios
        .iter()
        .filter(|s| s.name == "missing_entry_records")
        .flat_map(|s| s.steps.iter())
        .filter_map(|step| match step {
            Step::Frame { bytes, .. } => dif::decode(bytes).ok().map(|(f, _)| f),
            Step::Enter(_) | Step::Wait(_) => None,
        })
        .flat_map(|f| f.statuses.clone())
        .filter(|s| s.kind == dif::STATUS_ENTRY_NOT_AUDITED)
        .map(|s| (s.text.as_str().to_owned(), s.msg, s.flags, s.next_step))
        .collect();
    let line = |n: u8| {
        (
            format!("ENTRY NOT AUDITED {n} - REPORT TO TECHNICIAN"),
            827,
            dif::FLAG_REQUIRED,
            dif::STEP_REPORT_TO_TECHNICIAN,
        )
    };
    assert_eq!(said, [line(1), line(2)]);
}

/// The events of each frame of the scenario `name`, as (kind, phase, stop reason).
fn events_of(scenarios: &[oa_display_kit::Scenario], name: &str) -> Vec<Vec<(u8, u8, u8)>> {
    scenarios
        .iter()
        .filter(|s| s.name == name)
        .flat_map(|s| s.steps.iter())
        .filter_map(|step| match step {
            Step::Frame { bytes, .. } => dif::decode(bytes).ok().map(|(f, _)| {
                f.aural
                    .iter()
                    .map(|e| (e.kind, e.phase, e.stop_reason))
                    .collect()
            }),
            Step::Enter(_) | Step::Wait(_) => None,
        })
        .collect()
}

// Derivation: a conflict alert that starts, is raised, stops on suppression and says nothing after;
// a pair that opens that never sounds, sounds when it closes and stops, diverging, when it opens
// again; a terrain warning stopped by the aircraft's inhibit and an intruder pair stopped by its
// alert closing.
// REQ: OA-DIF-034, OA-DIF-045
#[test]
fn the_aural_scenarios_state_the_sounds_the_design_lists() {
    let scenarios = load_dir(&committed()).unwrap();
    let events = |name: &str| events_of(&scenarios, name);
    const CA: u8 = dif::AURAL_CONFLICT_ALERT;
    assert_eq!(
        events("aural_conflict"),
        [
            vec![(CA, dif::AURAL_START, 0)],
            vec![(CA, dif::AURAL_RAISED, 0)],
            vec![(CA, dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED)],
            vec![],
            vec![],
        ]
    );
    assert_eq!(
        events("aural_diverging"),
        [
            vec![],
            vec![],
            vec![(CA, dif::AURAL_START, 0)],
            vec![(CA, dif::AURAL_STOP, dif::AURAL_STOP_DIVERGING)],
            vec![],
        ]
    );
    // The intruder pair: sounds, is suppressed (acknowledged, one stop), stays quiet, and sounds
    // again from its own start when the suppression ends.
    const MCI: u8 = dif::AURAL_MODE_C_INTRUDER;
    assert_eq!(
        events("aural_intruder_suppressed"),
        [
            vec![(MCI, dif::AURAL_START, 0)],
            vec![(MCI, dif::AURAL_CONTINUING, 0)],
            vec![(MCI, dif::AURAL_STOP, dif::AURAL_STOP_ACKNOWLEDGED)],
            vec![],
            vec![(MCI, dif::AURAL_START, 0)],
        ]
    );
    // Emergency codes: three start together; the 7700 aircraft changes to 7500 (the 7700 sound
    // stops closed and the 7500 starts, in the order the events are made: the sounds due, then the
    // stops); the 7600 aircraft leaves its code; the last frame stops the rest. No grade stops
    // with a reason of acknowledged: nothing acknowledges these.
    const EM: u8 = dif::AURAL_EMERGENCY_CODE;
    let closed = dif::AURAL_STOP_ALERT_CLOSED;
    assert_eq!(
        events("aural_emergency_codes"),
        [
            vec![(EM, dif::AURAL_START, 0); 3],
            vec![(EM, dif::AURAL_CONTINUING, 0); 3],
            vec![
                (EM, dif::AURAL_START, 0),
                (EM, dif::AURAL_CONTINUING, 0),
                (EM, dif::AURAL_CONTINUING, 0),
                (EM, dif::AURAL_STOP, closed),
            ],
            vec![
                (EM, dif::AURAL_CONTINUING, 0),
                (EM, dif::AURAL_CONTINUING, 0),
                (EM, dif::AURAL_STOP, closed),
            ],
            vec![(EM, dif::AURAL_STOP, closed); 2],
        ]
    );
    // The ADS-B cases: the status alone, both sources agreeing, and the two differing (the higher
    // stands). A frame lists the sounds of its alerts first, then the stops. Frame 3 ends the first status (its sound stops), ends the third aircraft's status
    // (the 7500 alert closes and its 7600 begins, so it sounds again) and goes on for the second;
    // frame 4 the second aircraft's status goes on with no code, and frame 5 has none.
    assert_eq!(
        events("aural_emergency_adsb"),
        [
            vec![(EM, dif::AURAL_START, 0); 3],
            vec![(EM, dif::AURAL_CONTINUING, 0); 3],
            vec![
                (EM, dif::AURAL_CONTINUING, 0),
                (EM, dif::AURAL_START, 0),
                (EM, dif::AURAL_STOP, closed),
                (EM, dif::AURAL_STOP, closed),
            ],
            vec![(EM, dif::AURAL_CONTINUING, 0); 2],
            vec![(EM, dif::AURAL_STOP, closed); 2],
        ]
    );
    // An acknowledged emergency alert stays listed, its sound stops once, acknowledged, and the
    // other aircraft's goes on; the aircraft under a new code sounds again.
    let acknowledged = dif::AURAL_STOP_ACKNOWLEDGED;
    assert_eq!(
        events("aural_emergency_acknowledged"),
        [
            vec![(EM, dif::AURAL_START, 0); 2],
            vec![
                (EM, dif::AURAL_CONTINUING, 0),
                (EM, dif::AURAL_STOP, acknowledged)
            ],
            vec![(EM, dif::AURAL_CONTINUING, 0)],
            vec![(EM, dif::AURAL_START, 0), (EM, dif::AURAL_CONTINUING, 0)],
            vec![(EM, dif::AURAL_STOP, closed); 2],
        ]
    );
    let both = events("aural_terrain_and_intruder");
    assert_eq!(both[0].len(), 2);
    assert_eq!(both[1].len(), 2);
    assert!(both[1].iter().all(|e| e.1 == dif::AURAL_CONTINUING));
    assert_eq!(
        both[2],
        [
            (dif::AURAL_MODE_C_INTRUDER, dif::AURAL_CONTINUING, 0),
            (
                dif::AURAL_TERRAIN,
                dif::AURAL_STOP,
                dif::AURAL_STOP_ACKNOWLEDGED
            )
        ]
    );
    assert_eq!(
        both[3],
        [(
            dif::AURAL_MODE_C_INTRUDER,
            dif::AURAL_STOP,
            dif::AURAL_STOP_ALERT_CLOSED
        )]
    );
}

fn kit_on_reference() -> (oa_display_kit::Recording, Vec<oa_display_kit::Verdict>) {
    let scenarios = load_dir(&committed()).unwrap();
    let mut display = reference_display().unwrap();
    let recording = play(&mut display, &scenarios);
    let verdicts = evaluate(&recording);
    (recording, verdicts)
}

// REQ: OA-DIF-022, OA-DIF-039
#[test]
fn the_reference_display_passes_every_check_and_names_the_two_it_cannot_make() {
    let (recording, verdicts) = kit_on_reference();
    let text = render(&recording, &verdicts);
    for v in &verdicts {
        match v.id {
            "message_keys" | "entry_states_shown" => {
                assert_eq!(v.status, Status::NotCheckable, "{}\n{text}", v.id)
            }
            id => assert_eq!(v.status, Status::Pass, "{id}: {}\n{text}", v.reason),
        }
    }
    // The pairs below the warning grade past the 8 rows of the list are the only items the display
    // may not present, and the kit says it saw them: 6, and in `crowded` 1,015 of the 1,023 pairs
    // its full report holds.
    let presented = verdicts.iter().find(|v| v.id == "presented").unwrap();
    assert!(
        presented
            .reason
            .contains("; 1021 not presented for a reason the rules allow"),
        "{text}"
    );
    assert!(text.starts_with("This kit checks what the display says it did and cannot see pixels"));
}

/// The reference display with one lie told on the way out.
struct Liar {
    inner: ReferenceDisplay,
    lie: fn(&mut dif::PresentationReport),
}

impl DisplayUnderTest for Liar {
    fn present(&mut self, frame: &[u8]) -> Reply {
        let mut reply = self.inner.present(frame);
        if let Some(bytes) = &reply.report {
            let mut report = dif::decode_report(bytes).unwrap();
            (self.lie)(&mut report);
            let mut out = Vec::new();
            dif::encode_report(&report, &mut out).unwrap();
            reply.report = Some(out);
        }
        reply
    }
}

fn verdicts_of_liar(lie: fn(&mut dif::PresentationReport)) -> Vec<(&'static str, Status)> {
    let scenarios = load_dir(&committed()).unwrap();
    let mut display = Liar {
        inner: reference_display().unwrap(),
        lie,
    };
    evaluate(&play(&mut display, &scenarios))
        .into_iter()
        .map(|v| (v.id, v.status))
        .collect()
}

// REQ: OA-DIF-022, OA-DIF-033, OA-DIF-034
#[test]
fn the_reference_display_made_to_lie_fails_the_check_that_looks_at_the_lie() {
    let status =
        |v: &[(&'static str, Status)], id: &str| v.iter().find(|(i, _)| *i == id).unwrap().1;
    // Leaves out the last required item.
    let v = verdicts_of_liar(|r| {
        r.items.pop();
    });
    assert_eq!(status(&v, "reported_required"), Status::Fail);
    // Reports an item the frame never sent, where the report has room for one.
    let v = verdicts_of_liar(|r| {
        if r.items.len() < dif::REPORT_ITEMS_MAX {
            r.items.push(dif::ReportItem {
                section: dif::ITEM_STATUS,
                class: dif::STATUS_FEED,
                index: 900,
                outcome: dif::OUTCOME_PRESENTED,
                ..dif::ReportItem::default()
            })
        }
    });
    assert_eq!(status(&v, "nothing_unsent"), Status::Fail);
    // Says a frame it drew was another.
    let v = verdicts_of_liar(|r| r.frame_digest[5] ^= 0x40);
    assert_eq!(status(&v, "frame_digest"), Status::Fail);
    // Says it was slow.
    let v = verdicts_of_liar(|r| r.visible_ns += 400_000_000);
    assert_eq!(status(&v, "visible_time"), Status::Fail);
    // Says a warning-grade item was not presented, and a status.
    let v = verdicts_of_liar(|r| {
        if let Some(item) = r.items.iter_mut().find(|i| i.section == dif::ITEM_STATUS) {
            item.outcome = dif::OUTCOME_NOT_PRESENTED;
            item.reason = dif::REASON_LIST_FULL;
        }
    });
    assert_eq!(status(&v, "presented"), Status::Fail);
    // Shows its list upside down.
    let v = verdicts_of_liar(|r| r.rows.reverse());
    assert_eq!(status(&v, "list_order"), Status::Fail);
    // Says it showed none of the sounding events, or one the frame did not sound.
    let v = verdicts_of_liar(|r| {
        if let Some(aural) = r.aural.as_mut() {
            for a in aural.iter_mut() {
                a.outcome = dif::AURAL_NOT_SHOWN;
            }
        }
    });
    assert_eq!(status(&v, "aural_presented"), Status::Fail);
    let v = verdicts_of_liar(|r| {
        if let Some(aural) = r.aural.as_mut() {
            aural.push(dif::ReportAural {
                index: 400,
                outcome: dif::AURAL_SHOWN,
            });
        }
    });
    assert_eq!(status(&v, "aural_presented"), Status::Fail);
    // Says nothing of its aural events, nor then of what it left out: the kit names the gap.
    let v = verdicts_of_liar(|r| {
        r.aural = None;
        r.left_out.clear();
    });
    assert_eq!(status(&v, "aural_presented"), Status::NotCheckable);
}

// Derivation: the kit writes the rule for a pair moving apart again from the public text, with a dead
// band, because it cannot link the engine; the engine's own test (`tracks_diverging`) must say
// the same wherever the kit calls it. Pairs 11 km apart, levels from 0 to 2,000 ft apart, vertical
// rates of -1,500, 0 and 1,500 ft/min and speeds of -150, -30, 0, 30 and 150 m/s north for each,
// and the cases of an altitude or a vertical rate not stated.
// REQ: OA-DIF-034
#[test]
fn the_kits_rule_for_a_diverging_pair_is_the_engines() {
    use oa_display_kit::aural::{divergence, Divergence};
    let track = |key, lat_e7, north: i32, alt: i32, vrate: i32, known: bool| dif::TrackRecord {
        key,
        lat_e7,
        lon_e7: -870_000_000,
        altitude_ft: if known { alt } else { dif::NO_ALTITUDE },
        altitude_kind: if known {
            dif::ALT_REPORTED
        } else {
            dif::ALT_UNKNOWN
        },
        north_mmps: north * 1000,
        east_mmps: 0,
        vertical_rate_fpm: vrate,
        ..dif::TrackRecord::default()
    };
    let (mut compared, mut skipped) = (0usize, 0usize);
    for north_a in [-150, -30, 0, 30, 150] {
        for north_b in [-150, -30, 0, 30, 150] {
            for dz in [0, 500, 2_000, -500] {
                for vrate_a in [-1_500, 0, 1_500, dif::NOT_PROVIDED_I32] {
                    for vrate_b in [-1_500, 0, 1_500] {
                        for known_b in [true, false] {
                            let a = track(1, 400_000_000, north_a, 20_000, vrate_a, true);
                            let b = track(2, 401_000_000, north_b, 20_000 + dz, vrate_b, known_b);
                            let engine =
                                oa_regional_session::aural_events::tracks_diverging(&a, &b);
                            match divergence(&a, &b) {
                                Divergence::Diverging => assert!(engine, "{a:?} {b:?}"),
                                Divergence::NotDiverging => assert!(!engine, "{a:?} {b:?}"),
                                Divergence::Unclear => skipped += 1,
                            }
                            compared += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(
        compared > 1_000 && skipped < compared / 2,
        "{compared} {skipped}"
    );
}

// The display that links nothing of the engine draws what the display hosted in the session's
// scope state draws: every frame of every scenario gives the same report from both.
// REQ: OA-DIF-029
#[test]
fn the_display_without_the_engine_reports_what_the_one_in_the_session_reports() {
    use oa_display_interface as dif;
    use oa_display_kit::Step;
    use oa_reference_display::report::ReportId;
    use oa_regional_session::runtime::regional_draw_and_report;
    use oa_regional_session::scale_load::LoadVariant;
    use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};

    let mut hosted = new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).unwrap();
    let mut alone = reference_display().unwrap();
    let mut frames = 0;
    for scenario in load_dir(&committed()).unwrap() {
        for step in scenario.steps {
            let Step::Frame { bytes, .. } = step else {
                continue;
            };
            let Ok((decoded, info)) = dif::decode(&bytes) else {
                continue;
            };
            let id = ReportId {
                frame_digest: info.digest,
                position: 1,
                display_seq: 1,
                visible_ns: 0,
            };
            let want = regional_draw_and_report(&mut hosted, &decoded, &id).unwrap();
            let got = alone.draw(&bytes).unwrap().report;
            assert_eq!(got.items, want.items, "{}", scenario.name);
            assert_eq!(got.rows, want.rows, "{}", scenario.name);
            assert_eq!(got.frame_digest, want.frame_digest);
            frames += 1;
        }
    }
    assert!(frames >= 20, "{frames} frames compared");
}

// Derivation: the reference display shows a mark for each event that sounds and none for a stop,
// `SND` and then the net's two letters and the grade for each, on the strip's data-block row. The
// recorded scenario `aural_conflict` has a conflict alert starting at grade 2, raised to grade 3,
// and stopped when suppressed: the marks are `SND CA2`, `SND CA3` and none, and the report of each
// draw says shown for the mark that was drawn. The display plays nothing.
// REQ: OA-DSP-175
#[test]
fn the_reference_display_marks_each_sounding_event_and_a_stop_has_none() {
    let scenario = load_dir(&committed())
        .unwrap()
        .into_iter()
        .find(|s| s.name == "aural_conflict")
        .unwrap();
    let mut display = reference_display().unwrap();
    let mut seen = Vec::new();
    for step in &scenario.steps {
        let Step::Frame { bytes, .. } = step else {
            continue;
        };
        let drawn = display.draw(bytes).unwrap();
        let sounding = drawn
            .frame
            .aural
            .iter()
            .filter(|e| e.phase != dif::AURAL_STOP)
            .count();
        let report = drawn.report.aural.as_ref().unwrap();
        assert_eq!(report.len(), sounding);
        assert!(report.iter().all(|a| a.outcome == dif::AURAL_SHOWN));
        seen.push(
            ["SND CA2", "SND CA3"]
                .into_iter()
                .filter(|mark| display.drawn_text().contains(mark))
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(
        seen,
        [vec!["SND CA2"], vec!["SND CA3"], vec![], vec![], vec![]]
    );
}

// Derivation: the written list names the three kinds the kit and the engine know, with their nets,
// and says the kind that nothing raises and the alerts that have no sound; a list that falls out
// of step with the kit's own table is caught here.
// REQ: OA-CA-084
#[test]
fn the_written_list_names_what_the_engine_and_the_kit_sound() {
    let text = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/AURAL_ALERTS.md"),
    )
    .unwrap();
    for (kind, net, name) in [
        (
            dif::AURAL_CONFLICT_ALERT,
            dif::NET_CONFLICT_ALERT,
            "Conflict alert",
        ),
        (
            dif::AURAL_TERRAIN,
            dif::NET_TERRAIN,
            "Terrain (MSAW) warning",
        ),
        (
            dif::AURAL_MODE_C_INTRUDER,
            dif::NET_MODE_C_INTRUDER,
            "Mode C intruder alert",
        ),
        (
            dif::AURAL_EMERGENCY_CODE,
            dif::NET_EMERGENCY_CODE,
            "Emergency code",
        ),
    ] {
        let row = format!("| {kind} | {name} | {net} |");
        assert!(text.contains(&row), "{row}");
        assert_eq!(oa_display_kit::aural::kind_of(net), Some(kind));
        assert_eq!(
            oa_regional_session::aural_events::kind_of_net(net),
            Some(kind)
        );
    }
    for net in [
        dif::NET_LEVEL_BUST,
        dif::NET_ROUTE_CONFORMANCE,
        dif::NET_FINAL_MONITOR,
        dif::NET_WAKE_CUE,
        dif::NET_CONVERGING_RUNWAY,
        dif::NET_CONFLICT_PROBE,
        dif::NET_SPECIAL_USE_AIRSPACE,
    ] {
        assert_eq!(oa_display_kit::aural::kind_of(net), None);
        assert_eq!(oa_regional_session::aural_events::kind_of_net(net), None);
    }
    assert!(!text.contains("does not raise"));
    for word in [
        "EMRG", "RDOF", "HIJK", "LLNK", "`EM`", "`RF`", "`HJ`", "`LL`",
    ] {
        assert!(text.contains(word), "{word}");
    }
    assert!(text.contains("not public"));
}
