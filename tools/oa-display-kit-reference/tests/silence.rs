//! The silence rule at the reference display and on the committed scenarios: the display passes the
//! kit's three checks, the scenarios are the ones the design lists, and what the display draws does
//! not move or age while no frame comes (OA-DIF-046 to OA-DIF-048).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_display_interface as dif;
use oa_display_kit::{evaluate, load_dir, play, DisplayUnderTest, Scenario, Status, Step};
use oa_display_kit_reference::{reference_display, synthetic_adaptation};
use oa_reference_display::display::{Display, DisplaySetup};
use oa_reference_display::report::ReportId;
use std::path::PathBuf;

const MS: u64 = 1_000_000;

fn committed() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/interface/vectors/kit")
}

fn silence_scenarios() -> Vec<Scenario> {
    let all = load_dir(&committed()).unwrap();
    let mut mine: Vec<Scenario> = all
        .into_iter()
        .filter(|s| s.name.starts_with("silence_"))
        .collect();
    mine.sort_by(|a, b| a.name.cmp(&b.name));
    mine
}

fn waits(s: &Scenario) -> Vec<u64> {
    s.steps
        .iter()
        .filter_map(|step| match step {
            Step::Wait(ns) => Some(ns / MS),
            _ => None,
        })
        .collect()
}

fn frames(s: &Scenario) -> Vec<&Vec<u8>> {
    s.steps
        .iter()
        .filter_map(|step| match step {
            Step::Frame { bytes, .. } => Some(bytes),
            _ => None,
        })
        .collect()
}

fn limit_of(bytes: &[u8]) -> i64 {
    dif::decode(bytes).unwrap().0.facts.unwrap().frozen_limit_ns
}

// REQ: OA-DIF-048
#[test]
fn the_silence_scenarios_are_the_four_the_design_lists_with_their_gaps_and_frames() {
    // Derivation: each wait is asked of the display at the clock it brings: 4,999 ms is 1 ms short
    // of the engine's 5 s, 1 ms more reaches it, 250 ms more is the catching-up time after it.
    let scenarios = silence_scenarios();
    let names: Vec<&str> = scenarios.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "silence_after_first_frame",
            "silence_frame_limit",
            "silence_short_gap",
            "silence_stated"
        ]
    );
    let [after, own, short, stated] = &scenarios[..] else {
        panic!("four scenarios")
    };
    // Right after the first frame: quiet 1 ms short of the limit, then at it, 250 ms after it, and
    // a long time after; then a frame and 250 ms of it.
    assert_eq!(waits(after), [4_999, 1, 250, 5_000, 250]);
    assert_eq!(frames(after).len(), 2);
    // A frame that gives 2 s: quiet at 1,999 ms; the next, that gives 5 s, quiet at 4,999 ms; the
    // third gives 60 s, which the rule holds to 5 s: quiet at 4,999 ms, silent at 5 s.
    assert_eq!(waits(own), [1_999, 1, 250, 4_999, 1, 250, 4_999, 1, 250]);
    let f = frames(own);
    assert_eq!(
        (limit_of(f[0]), limit_of(f[1])),
        (2_000_000_000, 5_000_000_000)
    );
    // Gaps shorter than the limit, between frames, none of them asked for a notice.
    assert_eq!(waits(short), [4_999, 4_999, 1_999, 4_999]);
    // The long gap, the repeat, the frame that does not decode, the entry and the frame that ends it.
    assert_eq!(waits(stated), [4_999, 1, 250, 2_000, 0, 0, 0, 250, 4_749]);
    let f = frames(stated);
    assert_eq!(f.len(), 4);
    assert_eq!(f[0], f[1], "the second frame is the first again");
    assert!(dif::decode(f[2]).is_err(), "the third does not decode");
    assert_eq!(limit_of(f[0]), 5_000_000_000);
    assert_eq!(
        stated
            .steps
            .iter()
            .filter(|s| matches!(s, Step::Enter(_)))
            .count(),
        1
    );
}

// REQ: OA-DIF-048
#[test]
fn the_reference_display_passes_the_three_silence_checks_on_the_silence_scenarios_alone_and_together(
) {
    // Derivation: ten questions fall in silence outside the catching-up time, and twelve in the
    // live state; one entry is made during silence.
    let rec = play(&mut reference_display().unwrap(), &silence_scenarios());
    let v = evaluate(&rec);
    let of = |id: &str| v.iter().find(|v| v.id == id).unwrap();
    for id in ["silence_stated", "silence_quiet", "silence_entries"] {
        assert_eq!(of(id).status, Status::Pass, "{id}: {}", of(id).reason);
    }
    assert!(of("silence_stated").reason.starts_with("10 questions"));
    assert!(of("silence_quiet").reason.starts_with("12 questions"));
    // No other check fails on them either.
    assert!(v.iter().all(|v| v.status != Status::Fail), "{v:?}");
    // Each scenario alone is as it is together: the display is carried from one to the next.
    for s in silence_scenarios() {
        let rec = play(&mut reference_display().unwrap(), std::slice::from_ref(&s));
        let v = evaluate(&rec);
        assert!(v.iter().all(|v| v.status != Status::Fail), "{}", s.name);
    }
}

fn display_and_frame() -> (Display, dif::PresentationFrame) {
    let a = synthetic_adaptation().unwrap();
    let display = Display::new(&DisplaySetup {
        snapshot: &a.snapshot,
        view: a.view,
        profile: a.profile,
        msaw_marker_budget: a.msaw_marker_budget,
    })
    .unwrap();
    let scenario = silence_scenarios()
        .into_iter()
        .find(|s| s.name == "silence_stated")
        .unwrap();
    let bytes = frames(&scenario)[0].clone();
    (display, dif::decode(&bytes).unwrap().0)
}

// REQ: OA-DIF-047
#[test]
fn during_silence_the_scope_keeps_the_last_picture_bit_for_bit_and_a_repeat_does_not_end_it() {
    // Derivation: the scope's list is built from a frame alone. After 5 s, after 500 s and after
    // asking again, the list is the one the frame made: nothing moved, nothing aged, nothing
    // blanked. The same frame handed over at 6 s is a repeat, so the age at 7 s is 7 from the first.
    let (mut display, frame) = display_and_frame();
    display.draw_at(0, &frame).unwrap();
    let picture = display.scope_list().clone();
    assert!(display.picture_kept());
    assert_eq!(display.silence(4_999_999_999).unwrap(), dif::Silence::Live);
    assert!(display.silence_screen().list.texts.x.is_empty());
    for now in [5_000_000_000, 500_000_000_000] {
        assert!(matches!(
            display.silence(now).unwrap(),
            dif::Silence::Silent { .. }
        ));
        assert_eq!(display.scope_list(), &picture, "at {now}");
        assert!(display.picture_kept());
        assert!(!display.silence_screen().list.texts.x.is_empty());
    }
    display.draw_at(6_000_000_000, &frame).unwrap();
    assert_eq!(
        display.silence(7_000_000_000).unwrap(),
        dif::Silence::Silent {
            age_ns: 7_000_000_000
        }
    );
    assert!(display
        .silence_screen()
        .list
        .text
        .contains("NO FRAME FOR 7.0 S"));
    // A frame that is new clears it, and the picture is that frame's.
    let mut next = frame.clone();
    next.header.sequence += 1;
    display.draw_at(8_000_000_000, &next).unwrap();
    assert_eq!(display.silence(8_000_000_000).unwrap(), dif::Silence::Live);
    assert!(display.silence_screen().list.texts.x.is_empty());
}

// REQ: OA-DIF-047
#[test]
fn the_reference_display_states_its_silence_from_the_notice_it_placed_and_counts_an_entry_made_meanwhile(
) {
    // Derivation: the statement is read off the words on the notice's list, so an age of 7.25 s is
    // stated as 7.2 s (rounded down to a tenth), and an entry made at 6 s is counted once.
    let mut display = reference_display().unwrap();
    let (_, frame) = display_and_frame();
    let mut bytes = Vec::new();
    dif::encode(&frame, &mut bytes).unwrap();
    display.at(0);
    let _ = display.present(&bytes);
    display.at(4_999 * MS);
    let live = display.silence().unwrap();
    assert!(!live.shown && live.picture_kept && live.entries_unanswered == 0);
    display.at(7_250 * MS);
    let silent = display.silence().unwrap();
    assert!(silent.shown && silent.picture_kept);
    assert_eq!(silent.age_ns, 7_200_000_000);
    let request = dif::EntryRequest {
        display_seq: 3,
        kind: dif::request_kind::NEXT,
        flags: 0,
        position: 1,
        principal: *b"ALICE\0\0\0",
        args: vec![],
    };
    assert!(display.enter(&request).is_some());
    assert_eq!(display.silence().unwrap().entries_unanswered, 1);
}

// Derivation: a frame is the whole picture. The old engine's frame has a conflict and aircraft no other frame
// has, so anything kept of it would make the two lists, or the two reports, differ.
// REQ: OA-DIF-057
#[test]
fn the_first_frame_of_another_engine_is_drawn_as_by_a_display_that_never_saw_the_one_before() {
    let a = synthetic_adaptation().unwrap();
    let fresh = || {
        Display::new(&DisplaySetup {
            snapshot: &a.snapshot,
            view: a.view,
            profile: a.profile,
            msaw_marker_budget: a.msaw_marker_budget,
        })
        .unwrap()
    };
    let scenarios = load_dir(&committed()).unwrap();
    let first = |s: &Scenario| dif::decode(frames(s).first()?).ok().map(|(f, _)| f);
    let mixed = scenarios.iter().find(|s| s.name == "conflict_mixed");
    let mut old = first(mixed.unwrap()).unwrap();
    let other = |key: &mut u32| {
        if *key != 0 {
            *key ^= 0x80_0000;
        }
    };
    old.tracks.iter_mut().for_each(|t| other(&mut t.key));
    for alert in &mut old.alerts {
        other(&mut alert.key_a);
        other(&mut alert.key_b);
    }
    assert!(!old.tracks.is_empty() && !old.alerts.is_empty());
    let mut compared = 0;
    for (name, new) in scenarios.iter().filter_map(|s| Some((&s.name, first(s)?))) {
        let drawn = |mut display: Display, now: u64| {
            display.draw_at(now, &new).unwrap();
            let id = ReportId {
                frame_digest: [7; 32],
                position: 1,
                display_seq: 1,
                visible_ns: 0,
            };
            let mut report = dif::PresentationReport::default();
            display.report(&new, &id, &mut report);
            (display.scope_list().clone(), report)
        };
        let mut seen = fresh();
        seen.draw_at(0, &old).unwrap();
        let (list, report) = drawn(seen, 2_000 * MS);
        let (alone, report_alone) = drawn(fresh(), 0);
        assert!(list == alone, "{name}: {}\n{}", list.text, alone.text);
        assert_eq!(report, report_alone, "{name}");
        compared += 1;
    }
    assert!(compared > 20, "{compared} frames compared");
}

// Derivation: the display takes a frame at 10 s. At 11 s it connects again and is given the same frame, made
// 1 s before: nothing is drawn and no report made, and the notice comes at 15 s as it would have. A frame
// made before it is older whatever its number. A display that has shown nothing and is given a frame made
// 60 s before, by an engine whose step hangs, draws it and says its age at once.
// REQ: OA-DIF-059
#[test]
fn the_newest_frame_is_drawn_once_and_ages_from_when_it_was_made() {
    let scenarios = load_dir(&committed()).unwrap();
    let mixed = scenarios.iter().find(|s| s.name == "conflict_mixed");
    let frame = frames(mixed.unwrap())[0];
    let limit = u64::try_from(limit_of(frame)).unwrap().min(5_000 * MS);
    let mut display = reference_display().unwrap();
    display.at(10_000 * MS);
    assert!(display.present(frame).report.is_some());
    let drawn = display.drawn_text().to_owned();
    display.at(11_000 * MS);
    assert!(display.present_late(frame, 1_000 * MS).is_none());
    let (mut older, _) = dif::decode(frame).unwrap();
    older.header.sequence += 1;
    let mut bytes = Vec::new();
    dif::encode(&older, &mut bytes).unwrap();
    assert!(display.present_late(&bytes, 1_001 * MS).is_none());
    assert_eq!(display.drawn_text(), drawn);
    let mut shown = |now: u64| {
        display.at(now);
        display.silence().unwrap()
    };
    assert!(!shown(10_000 * MS + limit - 1).shown);
    assert!(shown(10_000 * MS + limit).shown);

    let mut fresh = reference_display().unwrap();
    fresh.at(1_000 * MS);
    let reply = fresh.present_late(frame, 60_000 * MS).unwrap();
    let report = dif::decode_report(&reply.report.unwrap()).unwrap();
    let engine_time = dif::decode(frame).unwrap().0.header.engine_time_ns;
    assert!(report.visible_ns >= engine_time + 60_000_000_000);
    let notice = fresh.silence().unwrap();
    assert!(notice.shown && notice.picture_kept);
    assert_eq!(notice.age_ns, 60_000 * MS);
}
