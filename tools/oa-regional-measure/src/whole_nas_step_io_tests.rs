//! The step thread never waits on the disk (row w2-67): a file operation of the paced step that
//! stalls for two seconds runs on another thread and makes no step start late. The input log's and
//! the evidence's own operations are tested beside the log, in `oa-regional-session`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::input::NormalizedEvent;
use crate::recordings_stream::NormalizedStreamSummary;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::whole_nas::{run_whole_nas_events, WholeNasConfig};
use crate::whole_nas_commands::CommandConfig;
use crate::whole_nas_frames::{FramesConfig, FramesView};
use oa_regional_session::step_io::{arm_stall_after, take_stall};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Seconds the stalled operation holds.
const STALL: Duration = Duration::from_secs(2);
/// The least margin a step may leave in a run whose disk stalled once: half the second. Its own
/// time and its late start both count against it.
const MARGIN_LIMIT_MS: f64 = 500.0;
const SECONDS: u32 = 12;

/// The paced runs time the machine, and these tests assert on how much of each second a step used:
/// a run is held to half its second by margin. Run together (a test thread each, all heavy) they
/// starve one another of the cores, and a step's own time then reads as a late one. One paced run
/// at a time, so no run times another; the load of other processes is not ours to remove, and
/// the stall's own effect (two seconds on the step thread) is far over what it leaves.
pub(crate) static PACED_RUNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Holds the paced-run lock; a test that failed while holding it does not stop the others.
pub(crate) fn one_paced_run() -> std::sync::MutexGuard<'static, ()> {
    PACED_RUNS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn events_at(second: u32) -> Vec<NormalizedEvent> {
    let spec = LoadSpec {
        seed: 7,
        aircraft: 30,
        variant: LoadVariant::Conus,
    };
    ScaleLoad::new(spec).batch(second).unwrap().events
}

/// A paced run of twelve seconds writing every file, an hour being four updates.
fn config(dir: &Path, commands: bool) -> WholeNasConfig {
    let log = dir.join("input-log");
    std::fs::create_dir_all(&log).unwrap();
    WholeNasConfig {
        pace: true,
        progress: true,
        safety_digest: true,
        grade_files: true,
        memory_series: true,
        hour_updates: 4,
        record: Some(dir.to_path_buf()),
        frames: Some(FramesConfig {
            dir: dir.to_path_buf(),
            every: 4,
            view: FramesView::Operational,
        }),
        commands: commands.then_some(CommandConfig {
            dir: log,
            seed: 3,
            every_s: 1,
            group_commit: true,
        }),
        ..WholeNasConfig::default()
    }
}

fn feed(
    sink: &mut dyn FnMut(NormalizedEvent) -> Result<(), String>,
) -> Result<Option<NormalizedStreamSummary>, String> {
    for second in 1..=SECONDS {
        for event in events_at(second) {
            sink(event)?;
        }
    }
    Ok(None)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-step-io-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The least margin any update of the run in `dir` left, in milliseconds.
fn least_margin(dir: &Path) -> f64 {
    // seal-allow: test reads the margins file it wrote in its temp dir
    let margins = std::fs::read_to_string(dir.join("margins.csv")).unwrap();
    margins
        .lines()
        .skip(1)
        .map(|l| l.split(',').nth(2).unwrap().parse::<f64>().unwrap())
        .fold(f64::MAX, f64::min)
}

/// Runs with the operation `label` stalled once, after the `skip` runs of it that setup makes.
/// The stall must run off the step thread, which is this one, and leave every update its margin.
fn assert_not_late(name: &str, label: &'static str, skip: u32) {
    let _alone = one_paced_run();
    let dir = scratch(name);
    arm_stall_after(&dir, label, skip, STALL);
    run_whole_nas_events(&config(&dir, true), feed).unwrap();
    let thread = take_stall(&dir, label);
    let margin = least_margin(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(thread.is_some(), "the run never reached {label}");
    let thread = thread.unwrap();
    assert_ne!(
        thread,
        std::thread::current().id(),
        "{label} ran on the step thread"
    );
    assert!(
        margin >= MARGIN_LIMIT_MS,
        "a stall of {label} left an update {margin} ms of its second"
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_track_file_create_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_track_file_create_does_not_delay_a_step",
        "tracks-create",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_track_write_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_track_write_does_not_delay_a_step",
        "tracks-write",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_track_hour_sync_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_track_hour_sync_does_not_delay_a_step",
        "tracks-sync",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_memory_series_write_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_memory_series_write_does_not_delay_a_step",
        "series-write",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_hourly_append_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_hourly_append_does_not_delay_a_step",
        "append-hourly.tsv",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_updates_append_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_updates_append_does_not_delay_a_step",
        "append-updates.csv",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_margins_append_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_margins_append_does_not_delay_a_step",
        "append-margins.csv",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_commands_append_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_commands_append_does_not_delay_a_step",
        "append-commands.csv",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_input_log_line_append_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_input_log_line_append_does_not_delay_a_step",
        "append-input-log.tsv",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_chunk_scan_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_chunk_scan_does_not_delay_a_step",
        "window-scan",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_audit_chain_sizing_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_audit_chain_sizing_does_not_delay_a_step",
        "audit-size",
        0,
    );
}

// An audited command is shown as accepted only once its record is on disk; the step must not
// wait for that with it.
// REQ: OA-REG-097
#[test]
fn a_stalled_audit_chain_sync_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_audit_chain_sync_does_not_delay_a_step",
        "audit-sync",
        0,
    );
}

// The append of an audited command's record to the entry audit chain ("audit-write") stays on
// the step thread, which applies the command only once it has succeeded: no test holds it.
// REQ: OA-REG-097
#[test]
fn a_stalled_frame_write_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_frame_write_does_not_delay_a_step",
        "frame-write",
        0,
    );
}

// REQ: OA-REG-097
#[test]
fn a_stalled_progress_line_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_progress_line_does_not_delay_a_step",
        "stderr-progress",
        0,
    );
}

// The log's header is written as the log is made, before the first update.
// REQ: OA-REG-097
#[test]
fn a_stalled_input_log_write_does_not_delay_a_step() {
    assert_not_late(
        "a_stalled_input_log_write_does_not_delay_a_step",
        "input-log-write",
        1,
    );
}

// Derivation: the feed gives the third second two seconds late, so that update misses its
// deadline and the run says so; the line is written off the step thread.
// REQ: OA-REG-097
#[test]
fn a_missed_deadline_line_is_written_off_the_step_thread() {
    let _alone = one_paced_run();
    let dir = scratch("missed");
    arm_stall_after(&dir, "stderr-missed", 0, STALL);
    run_whole_nas_events(
        &config(&dir, false),
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=6 {
                if second == 3 {
                    std::thread::sleep(Duration::from_millis(2_500));
                }
                for event in events_at(second) {
                    sink(event)?;
                }
            }
            Ok(None)
        },
    )
    .unwrap();
    let thread = take_stall(&dir, "stderr-missed");
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(
        thread.expect("a deadline was missed"),
        std::thread::current().id()
    );
}
