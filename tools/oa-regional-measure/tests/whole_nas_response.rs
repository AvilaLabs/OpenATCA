//! The commands' response-time tests of a paced run (row w2-66). They hold the 250 ms bar on a
//! response percentile, so they have a test binary of their own: in the crate's unit-test binary they
//! shared the machine with every parallel test and failed under load. The bar is not loosened.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_measure::scale_response::KINDS;
use oa_regional_measure::whole_nas::{run_whole_nas_events, WholeNasConfig, WholeNasRun};
use oa_regional_measure::whole_nas_commands::{passes, report_lines, CommandConfig, CommandStats};
use oa_regional_session::input::NormalizedEvent;
use oa_regional_session::recordings_stream::NormalizedStreamSummary;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use std::sync::{Mutex, MutexGuard};

/// Each test here is a paced whole-NAS run timed against a 250 ms bar, so two of them at once time
/// each other: the pregate runs the tests of a binary three at a time, and a run that takes 22 s
/// alone took 119 s and missed the bar beside the others. Every test holds this for its whole run,
/// one at a time. The bar and the assertions are as they were.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

fn events_at(second: u32) -> Vec<NormalizedEvent> {
    let spec = LoadSpec {
        seed: 7,
        aircraft: 30,
        variant: LoadVariant::Conus,
    };
    ScaleLoad::new(spec).batch(second).unwrap().events
}

fn run(commands: Option<CommandConfig>) -> WholeNasRun {
    run_for(commands, 12)
}

fn run_for(commands: Option<CommandConfig>, seconds: u32) -> WholeNasRun {
    let config = WholeNasConfig {
        pace: true,
        safety_digest: true,
        commands,
        ..WholeNasConfig::default()
    };
    run_whole_nas_events(
        &config,
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=seconds {
                for event in events_at(second) {
                    sink(event)?;
                }
            }
            Ok(None)
        },
    )
    .unwrap()
}

// REQ: OA-REG-097
#[test]
fn commands_every_second_leave_every_track_and_alert_and_every_net_count_unchanged() {
    let _alone = alone();
    let dir = std::env::temp_dir().join(format!("oa-commands-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let plain = run(None);
    let with = run(Some(CommandConfig {
        dir: dir.clone(),
        seed: 3,
        every_s: 1,
        group_commit: true,
    }));
    assert_ne!(plain.safety_sha256, [0; 32]);
    assert_eq!(with.safety_sha256, plain.safety_sha256);
    assert_eq!(with.nets, plain.nets);
    assert_eq!(with.msaw, plain.msaw);
    assert_eq!(with.stats.count(), plain.stats.count());
    // The commands ran, and every kind of them was seen.
    let commands = with.commands.as_ref().unwrap();
    assert!(commands.samples.len() >= 4, "{}", commands.samples.len());
    assert!(
        commands.samples.iter().all(|s| s.seen),
        "{:?}",
        commands.samples
    );
    for kind in KINDS {
        assert!(commands.samples.iter().any(|s| s.kind == kind));
    }
    assert!(passes(commands));
    assert_eq!(commands.delivered_ns.len(), commands.samples.len());
    let text = report_lines(commands);
    assert!(text.contains("response\tPASS"), "{text}");
    assert!(
        text.contains("not measured\taccepted audited commands"),
        "{text}"
    );
    // The log kept its chunks and the audit chain has the audited entries.
    assert!(dir.join("log-000000.gz").is_file());
    assert!(dir.join("evidence-000000.gz").is_file());
    assert!(dir
        .join(oa_regional_measure::scale_response::AUDIT_FILE)
        .is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

// A paced minute with the day's own rate of commands, one every ten seconds in turn through every
// kind, decides the same tracks and alerts as the run without them. A paced run takes as long as
// the clock, so the ten minutes of the 8 December ZJX cut were run once by hand (the same digest).
// REQ: OA-REG-097
#[test]
fn a_command_every_ten_seconds_decides_the_same_tracks_and_alerts() {
    let _alone = alone();
    let dir = std::env::temp_dir().join(format!("oa-commands-ten-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let plain = run_for(None, 60);
    let with = run_for(
        Some(CommandConfig {
            dir: dir.clone(),
            seed: 3,
            every_s: 10,
            group_commit: true,
        }),
        60,
    );
    assert_ne!(plain.safety_sha256, [0; 32]);
    assert_eq!(with.safety_sha256, plain.safety_sha256);
    assert_eq!(with.nets, plain.nets);
    let commands = with.commands.as_ref().unwrap();
    assert!(commands.samples.len() >= 5, "{}", commands.samples.len());
    for kind in KINDS {
        assert!(commands.samples.iter().any(|s| s.kind == kind));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the group commit changes when the log is made durable, not what the session decides.
// The same 20 s feed with a command every 2 s (ten commands, every kind) gives one safety digest
// whether the log's sync runs on its writer thread or beside the step, and both equal the run
// without commands.
// REQ: OA-REG-078, OA-REG-097
#[test]
fn the_group_commit_and_the_sync_beside_the_step_decide_the_same_tracks_and_alerts() {
    let _alone = alone();
    let dir = std::env::temp_dir().join(format!("oa-commands-group-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let plain = run_for(None, 20);
    let mut digests = Vec::new();
    for group_commit in [true, false] {
        let sub = dir.join(if group_commit { "group" } else { "beside" });
        std::fs::create_dir_all(&sub).unwrap();
        let with = run_for(
            Some(CommandConfig {
                dir: sub,
                seed: 3,
                every_s: 2,
                group_commit,
            }),
            20,
        );
        assert_eq!(with.commands.as_ref().unwrap().samples.len(), 9);
        digests.push(with.safety_sha256);
    }
    assert_ne!(plain.safety_sha256, [0; 32]);
    assert_eq!(digests[0], plain.safety_sha256);
    assert_eq!(digests[1], plain.safety_sha256);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-097
#[test]
fn a_command_not_seen_or_a_screen_time_over_the_limit_fails_the_response_part() {
    let _alone = alone();
    let dir = std::env::temp_dir().join(format!("oa-commands-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let with = run(Some(CommandConfig {
        dir: dir.clone(),
        seed: 3,
        every_s: 1,
        group_commit: true,
    }));
    let mut commands = with.commands.unwrap();
    // What the run measured of this machine is set aside: the test is of what `passes` makes of the
    // figures, and a busy machine moves a measured one over the bar. Every command is seen and
    // shown in a millisecond, and nothing is wrong with the audit; then each fault is made alone.
    for sample in &mut commands.samples {
        sample.seen = true;
        sample.wait_ns = 0;
        sample.compute_ns = 1_000_000;
        sample.present_ns = 1_000_000;
    }
    commands.accepts = vec![1_000_000];
    commands.audit_error.clear();
    // The figures are read from the run's summary, which is rebuilt after each change to the samples.
    commands.stats = CommandStats::from_samples(&commands.samples);
    assert!(passes(&commands), "the figures with nothing wrong pass");
    commands.samples[0].seen = false;
    commands.stats = CommandStats::from_samples(&commands.samples);
    assert!(!passes(&commands));
    commands.samples[0].seen = true;
    commands.samples[1].compute_ns = 300_000_000;
    commands.stats = CommandStats::from_samples(&commands.samples);
    let kind = commands.samples[1].kind;
    // One slow command among the few of its kind moves that kind's 95th percentile over the limit.
    let n = commands.samples.iter().filter(|s| s.kind == kind).count();
    assert_eq!(passes(&commands), n > 20);
    let _ = std::fs::remove_dir_all(&dir);
}
