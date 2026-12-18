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

// REQ: OA-DIF-021, OA-DIF-039
#[test]
fn the_scenarios_exercise_what_the_design_lists() {
    let scenarios = load_dir(&committed()).unwrap();
    let names: Vec<&str> = scenarios.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "conflict_mixed",
            "degraded",
            "entry_round_trip",
            "mode_c_intruder",
            "quiet",
            "statuses",
            "terrain",
            "track_control_round_trip",
            "unknown_required_section"
        ]
    );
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
                Step::Enter(_) => None,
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
    // The 6 pairs below the warning grade past the rows of the list are the only items the display
    // may leave out, and the kit says it saw them.
    let presented = verdicts.iter().find(|v| v.id == "presented").unwrap();
    assert!(
        presented
            .reason
            .contains("6 not presented for a reason the rules allow"),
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

// REQ: OA-DIF-022
#[test]
fn the_reference_display_made_to_lie_fails_the_check_that_looks_at_the_lie() {
    let status =
        |v: &[(&'static str, Status)], id: &str| v.iter().find(|(i, _)| *i == id).unwrap().1;
    // Leaves out the last required item.
    let v = verdicts_of_liar(|r| {
        r.items.pop();
    });
    assert_eq!(status(&v, "reported_required"), Status::Fail);
    // Reports an item the frame never sent.
    let v = verdicts_of_liar(|r| {
        r.items.push(dif::ReportItem {
            section: dif::ITEM_STATUS,
            class: dif::STATUS_FEED,
            index: 900,
            outcome: dif::OUTCOME_PRESENTED,
            ..dif::ReportItem::default()
        })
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
