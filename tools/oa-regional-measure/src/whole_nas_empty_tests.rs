//! A second made only of candidates that do not apply is a second with no events (row w2-66): the
//! day run steps it as its clock tick, plain and through the input log with commands.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::whole_nas::{run_whole_nas_events, WholeNasConfig, WholeNasRun};
use crate::whole_nas_commands::CommandConfig;
use oa_regional_session::input::{EventKind, NormalizedEvent};
use oa_regional_session::recordings_stream::NormalizedStreamSummary;
use oa_regional_session::scale_load::{LoadSpec, LoadVariant, ScaleLoad};

/// The second whose events are replaced.
const MIDDLE: u32 = 7;
const SECONDS: u32 = 14;

fn events_at(second: u32) -> Vec<NormalizedEvent> {
    let spec = LoadSpec {
        seed: 7,
        aircraft: 30,
        variant: LoadVariant::Conus,
    };
    ScaleLoad::new(spec).batch(second).unwrap().events
}

/// A ground report of an aircraft that has no track, at `second`.
fn stray_ground(second: u32) -> NormalizedEvent {
    let mut event = events_at(second).into_iter().next().unwrap();
    event.kind = EventKind::Ground;
    event.identity.aircraft_address = 0x00AB_CDEF;
    event.sequence = event.sequence.saturating_add(1_000_000);
    event
}

fn run(middle: Vec<NormalizedEvent>, commands: Option<CommandConfig>) -> WholeNasRun {
    let config = WholeNasConfig {
        safety_digest: true,
        commands,
        ..WholeNasConfig::default()
    };
    run_whole_nas_events(
        &config,
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=SECONDS {
                let events = if second == MIDDLE {
                    middle.clone()
                } else {
                    events_at(second)
                };
                for event in events {
                    sink(event)?;
                }
            }
            Ok(None)
        },
    )
    .unwrap()
}

fn commands_in(name: &str) -> CommandConfig {
    let dir = std::env::temp_dir().join(format!("oa-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    CommandConfig {
        dir,
        seed: 3,
        every_s: 1,
        group_commit: false,
    }
}

// Derivation: the day of 8 Dec has a second at 22,712 whose only event is a ground report of an
// aircraft with no track. The run stopped there, plain with "cutoff contained only non-applicable
// phase candidates" and with commands with "the logged step gave no frame". Such a second is a
// second with no events: it steps, publishes a frame (one update for every second given), and the
// safety digest of the run is that of a run whose second is empty.
// REQ: OA-REG-097
#[test]
fn a_second_of_only_non_applicable_candidates_gives_the_digest_of_an_empty_second() {
    let empty = run(Vec::new(), None);
    let candidates = run(vec![stray_ground(MIDDLE)], None);
    assert_eq!(empty.updates.len(), usize::try_from(SECONDS).unwrap());
    assert_eq!(candidates.updates.len(), empty.updates.len());
    assert_eq!(candidates.safety_sha256, empty.safety_sha256);
    assert_ne!(empty.safety_sha256, [0; 32]);
    assert_eq!(
        candidates.updates[usize::try_from(MIDDLE).unwrap()].tracks,
        empty.updates[usize::try_from(MIDDLE).unwrap()].tracks
    );
}

// Derivation: with commands the cutoff goes through the input log, which records the step of the
// candidates and the clock tick that follows it, so the run goes on, the log has no failure, and
// the digest is again that of the empty second with the same commands.
// REQ: OA-REG-097
#[test]
fn the_same_second_goes_through_the_input_log_with_commands() {
    let empty_commands = commands_in("empty-second");
    let candidates_commands = commands_in("candidate-second");
    let empty = run(Vec::new(), Some(empty_commands.clone()));
    let candidates = run(
        vec![stray_ground(MIDDLE)],
        Some(candidates_commands.clone()),
    );
    let _ = std::fs::remove_dir_all(&empty_commands.dir);
    let _ = std::fs::remove_dir_all(&candidates_commands.dir);
    assert_eq!(candidates.updates.len(), empty.updates.len());
    assert_eq!(candidates.safety_sha256, empty.safety_sha256);
    let with = candidates.commands.as_ref().unwrap();
    assert!(with.log_line.contains("0 failures"), "{}", with.log_line);
    // The log holds a record for each second, one more for the clock tick of the middle one, and
    // the commands of the run.
    let records = |run: &WholeNasRun| {
        let line = &run.commands.as_ref().unwrap().log_line;
        line.split_whitespace()
            .nth(2)
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    assert_eq!(records(&candidates), records(&empty) + 1);
}
