//! The takeover, seen from the display (row w5-18, LS-005, OA-DIF-041): the main engine is killed,
//! the backup's stream goes through the adapter, and the same reference display keeps presenting,
//! shows the status that says whose picture it is, and has the kit run against it.
//!
//! The main engine here is the session on its synthetic load, stopped after ten updates (the kill);
//! the backup's stream is the DIS2 text a backup that saw the same aircraft writes after it. The real
//! drill's own stream (`dis-drill --scenario kill`, `dissimilar/README.md`) can be given with
//! `OA_DIS_DRILL_STREAM` and, if wanted, `OA_DIS_DRILL_FROM_MS`; that run is a measurement and is
//! not part of the checked-in tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use oa_dis_adapter::{encode, status, Adapter};
use oa_display_interface as dif;
use oa_display_kit::{evaluate, play, Scenario, Status, Step};
use oa_display_kit_reference::{reference_display, ReferenceDisplay};
use oa_regional_session::runtime::{regional_clock_tick, regional_step};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use oa_regional_session::scale_run::{centre_for, new_runtime, profile_for};

const SEED: u64 = 20_261_217;

/// The frames of the main engine for seconds 1 to `last`, drawn on `display`; the last frame.
fn main_engine(display: &mut ReferenceDisplay, last: u32) -> dif::PresentationFrame {
    let load = ScaleLoad::new(LoadSpec {
        seed: SEED,
        aircraft: 20,
        variant: LoadVariant::Dense,
    });
    let mut runtime =
        new_runtime(centre_for(LoadVariant::Dense), profile_for(true), false).expect("runtime");
    let mut frame = None;
    for second in 1..=last {
        regional_step(&mut runtime, &load.batch(second).unwrap()).unwrap();
        let bytes = runtime.presentation_bytes().to_vec();
        let drawn = display
            .draw(&bytes)
            .expect("the main engine's frame is drawn");
        assert!(drawn
            .report
            .items
            .iter()
            .all(|i| i.outcome == dif::OUTCOME_PRESENTED || i.reason != 0));
        frame = runtime.presentation_frame().cloned();
    }
    // The engine is killed here: it takes no more input and writes no more frames.
    let _ = regional_clock_tick;
    frame.expect("a frame")
}

/// The backup's DIS2 text for `cycles` seconds after `from_s`, from the aircraft of `frame`: the
/// same positions carried on at their velocities, and the first two as a conflict pair.
fn backup_stream(frame: &dif::PresentationFrame, from_s: i64, cycles: i64) -> String {
    let mut out = String::from("DIS2 dis-thread 0.1.0\nC 1300000 300000 120000\n");
    for step in 1..=cycles {
        let cycle_ms = (from_s + step) * 1000;
        out += &format!("B {cycle_ms}\n");
        let mut count = 0;
        for t in frame.tracks.iter().take(12) {
            let alt = if t.altitude_kind == dif::ALT_REPORTED {
                t.altitude_ft.to_string()
            } else {
                "-".to_owned()
            };
            let (east, north) = (
                if t.east_mmps == dif::NOT_PROVIDED_I32 {
                    0
                } else {
                    t.east_mmps
                },
                if t.north_mmps == dif::NOT_PROVIDED_I32 {
                    0
                } else {
                    t.north_mmps
                },
            );
            out += &format!(
                "T {:06x} {} {} {alt} {east} {north} A 100\n",
                t.key, t.lat_e7, t.lon_e7
            );
            count += 1;
        }
        let pairs = if frame.tracks.len() >= 2 && step > 2 {
            let (a, b) = (frame.tracks[0].key, frame.tracks[1].key);
            out += &format!(
                "P {:06x} {:06x} {} {} 1 300000\n",
                a.min(b),
                a.max(b),
                (from_s + 3) * 1000,
                cycle_ms
            );
            1
        } else {
            0
        };
        out += "H status=ok ca_incomplete=0\n";
        out += &format!("E {cycle_ms} {count} {pairs}\n");
    }
    out
}

fn adapter_frames(text: &str, after: u64) -> Vec<dif::PresentationFrame> {
    let mut adapter = Adapter::after(after);
    text.lines()
        .filter_map(|l| adapter.line(l).expect("a good line"))
        .collect()
}

// REQ: OA-DIF-041
#[test]
fn the_same_display_keeps_presenting_from_the_backup_after_the_main_engine_is_killed() {
    let mut display = reference_display().expect("display");
    let before = main_engine(&mut display, 10);
    assert!(before.tracks.len() >= 2, "{}", before.tracks.len());
    let frames = adapter_frames(&backup_stream(&before, 10, 8), before.header.sequence);
    assert_eq!(frames.len(), 8);
    assert_eq!(frames[0].header.sequence, before.header.sequence + 1);
    let mut alerts_seen = 0;
    for frame in &frames {
        let bytes = encode(frame).unwrap();
        let drawn = display.draw(&bytes).expect("the backup's frame is drawn");
        // Every required item of the frame is in the report and is presented.
        let required = frame.alerts.len() + frame.statuses.len();
        let presented = drawn
            .report
            .items
            .iter()
            .filter(|i| i.outcome == dif::OUTCOME_PRESENTED)
            .count();
        assert_eq!(
            drawn.report.items.len(),
            required,
            "{:?}",
            drawn.report.items
        );
        assert_eq!(presented, required, "{:?}", drawn.report.items);
        // The status says whose picture it is, and is among the presented.
        let (place, status_record) = frame
            .statuses
            .iter()
            .enumerate()
            .find(|(_, s)| s.kind == dif::STATUS_BACKUP_TRACKING && s.subject == 0)
            .expect("the status stands in every frame");
        assert_eq!(status_record.text.as_str(), status::BACKUP_TRACKING);
        assert!(drawn
            .report
            .items
            .iter()
            .any(|i| i.section == dif::ITEM_STATUS
                && usize::from(i.index) == place
                && i.class == dif::STATUS_BACKUP_TRACKING
                && i.outcome == dif::OUTCOME_PRESENTED));
        alerts_seen += frame.alerts.len();
    }
    // The backup's conflict alert reached the display in the cycles it was open.
    assert_eq!(alerts_seen, 6);
}

// REQ: OA-DIF-041
#[test]
fn the_kit_runs_against_the_display_on_the_backups_frames_and_nothing_fails() {
    let mut display = reference_display().expect("display");
    let before = main_engine(&mut display, 10);
    let mut frames = adapter_frames(&backup_stream(&before, 10, 8), before.header.sequence);
    // The adapter states the backup's alerts and no sounds; the sounds are the display
    // interface's, stated by the engine's own decision (OA-DIF-032), so they are added here the
    // way the engine adds them before the kit reads the frames.
    let mut book = oa_regional_session::aural_events::AuralBook::new();
    for f in &mut frames {
        let now = f.header.engine_time_ns;
        book.update((now, 0), &f.alerts, &f.tracks, &mut f.aural);
    }
    let steps = frames
        .iter()
        .enumerate()
        .map(|(n, f)| Step::Frame {
            file: format!("backup_{}.hex", n + 1),
            bytes: encode(f).unwrap(),
            answers_entry: false,
            refused_version: false,
        })
        .collect();
    let scenario = Scenario {
        name: "backup".to_owned(),
        exercises: "the backup's frames through the adapter".to_owned(),
        steps,
    };
    let mut fresh = reference_display().expect("display");
    let recording = play(&mut fresh, &[scenario]);
    let verdicts = evaluate(&recording);
    for v in &verdicts {
        eprintln!("{:?} {} {}", v.status, v.id, v.reason);
    }
    let failed: Vec<_> = verdicts
        .iter()
        .filter(|v| v.status == Status::Fail)
        .map(|v| format!("{}: {}", v.id, v.reason))
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
}

// REQ: OA-DIF-041
#[test]
fn the_real_drills_stream_is_presented_when_one_is_given() {
    let Some(path) = std::env::var_os("OA_DIS_DRILL_STREAM") else {
        return;
    };
    let from_ms: i64 = std::env::var("OA_DIS_DRILL_FROM_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let file = std::io::BufReader::new(std::fs::File::open(path).expect("the stream"));
    let mut adapter = Adapter::new();
    let mut display = reference_display().expect("display");
    let mut shown = 0u32;
    let mut cycle_ms = 0i64;
    for line in std::io::BufRead::lines(file) {
        let line = line.unwrap();
        if let Some(rest) = line.strip_prefix("B ") {
            cycle_ms = rest.parse().unwrap_or(0);
        }
        // Blocks before the kill are read to keep the adapter's state, and not shown.
        if let Some(frame) = adapter.line(&line).expect("a good line") {
            if cycle_ms >= from_ms {
                let bytes = encode(&frame).unwrap();
                let drawn = display.draw(&bytes).expect("drawn");
                assert!(drawn
                    .report
                    .items
                    .iter()
                    .all(|i| i.outcome == dif::OUTCOME_PRESENTED || i.reason != 0));
                assert!(frame
                    .statuses
                    .iter()
                    .any(|s| s.kind == dif::STATUS_BACKUP_TRACKING));
                shown += 1;
                if shown == 120 {
                    break;
                }
            }
        }
    }
    assert!(shown > 0);
    eprintln!("real stream: {shown} frames presented");
}
