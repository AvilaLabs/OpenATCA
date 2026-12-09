//! Commands through a paced run (row w2-66).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::{passes, report_lines, CommandConfig};
use crate::input::NormalizedEvent;
use crate::recordings_stream::NormalizedStreamSummary;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
use crate::scale_response::KINDS;
use crate::whole_nas::{run_whole_nas_events, WholeNasConfig, WholeNasRun};

fn events_at(second: u32) -> Vec<NormalizedEvent> {
    let spec = LoadSpec {
        seed: 7,
        aircraft: 30,
        variant: LoadVariant::Conus,
    };
    ScaleLoad::new(spec).batch(second).unwrap().events
}

fn run(commands: Option<CommandConfig>) -> WholeNasRun {
    let config = WholeNasConfig {
        pace: true,
        safety_digest: true,
        commands,
        ..WholeNasConfig::default()
    };
    run_whole_nas_events(
        &config,
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=12 {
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
    let dir = std::env::temp_dir().join(format!("oa-commands-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let plain = run(None);
    let with = run(Some(CommandConfig {
        dir: dir.clone(),
        seed: 3,
        every_s: 1,
    }));
    assert_ne!(plain.safety_sha256, [0; 32]);
    assert_eq!(with.safety_sha256, plain.safety_sha256);
    assert_eq!(with.nets, plain.nets);
    assert_eq!(with.msaw, plain.msaw);
    assert_eq!(with.updates.len(), plain.updates.len());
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
    assert!(dir.join(crate::scale_response::AUDIT_FILE).is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-097
#[test]
fn a_command_not_seen_or_a_screen_time_over_the_limit_fails_the_response_part() {
    let dir = std::env::temp_dir().join(format!("oa-commands-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let with = run(Some(CommandConfig {
        dir: dir.clone(),
        seed: 3,
        every_s: 1,
    }));
    let mut commands = with.commands.unwrap();
    assert!(passes(&commands));
    commands.samples[0].seen = false;
    assert!(!passes(&commands));
    commands.samples[0].seen = true;
    commands.samples[1].compute_ns = 300_000_000;
    let kind = commands.samples[1].kind;
    // One slow command among the few of its kind moves that kind's 95th percentile over the limit.
    let n = commands.samples.iter().filter(|s| s.kind == kind).count();
    assert_eq!(passes(&commands), n > 20);
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-097
#[test]
fn the_grade_files_hold_a_block_per_update_with_every_live_track_and_change_no_digest() {
    use oa_zip::{GzipReader, InflateLimits};
    let dir = std::env::temp_dir().join(format!("oa-grade-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let plain = run(None);
    let config = WholeNasConfig {
        safety_digest: true,
        grade_files: true,
        record: Some(dir.clone()),
        ..WholeNasConfig::default()
    };
    let with = run_whole_nas_events(
        &config,
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=12 {
                for event in events_at(second) {
                    sink(event)?;
                }
            }
            Ok(None)
        },
    )
    .unwrap();
    assert_eq!(with.safety_sha256, plain.safety_sha256);
    assert!(with.track_bytes > 0);
    let bytes = std::fs::read(dir.join("tracks-0000.bin.gz")).unwrap();
    let mut reader = GzipReader::new(InflateLimits {
        max_output: 1 << 30,
        max_ratio: u64::MAX,
        ratio_exempt_bytes: u64::MAX,
    });
    let mut raw = Vec::new();
    reader
        .push::<()>(&bytes, &mut |b| {
            raw.extend_from_slice(b);
            Ok(())
        })
        .unwrap();
    // Every update is a block: a header and one 28-byte record for each live track.
    let mut at = 0usize;
    let mut blocks = 0usize;
    let mut tracks = Vec::new();
    let mut indexes = Vec::new();
    while at < raw.len() {
        let index = u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        let count = u32::from_le_bytes(raw[at + 12..at + 16].try_into().unwrap()) as usize;
        indexes.push(index);
        tracks.push(count);
        at += 16 + 28 * count;
        blocks += 1;
    }
    assert_eq!(at, raw.len());
    assert_eq!(blocks, with.updates.len());
    let live: Vec<usize> = with.updates.iter().map(|u| u.tracks as usize).collect();
    assert_eq!(tracks, live);
    let seconds: Vec<u32> = with.updates.iter().map(|u| u.second).collect();
    assert_eq!(indexes, seconds);
    let alerts = std::fs::read_to_string(dir.join("alerts.tsv")).unwrap();
    assert!(alerts.starts_with("state\taddr_a\taddr_b"));
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-097
#[test]
fn the_memory_series_itemises_the_run_and_the_two_display_buffers_and_changes_no_digest() {
    let dir = std::env::temp_dir().join(format!("oa-memory-series-{}", std::process::id()));
    let log = dir.join("input-log");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&log).unwrap();
    let plain = run(None);
    let config = WholeNasConfig {
        pace: true,
        safety_digest: true,
        grade_files: true,
        memory_series: true,
        record: Some(dir.clone()),
        commands: Some(CommandConfig {
            dir: log,
            seed: 3,
            every_s: 1,
        }),
        ..WholeNasConfig::default()
    };
    let with = run_whole_nas_events(
        &config,
        |sink| -> Result<Option<NormalizedStreamSummary>, String> {
            for second in 1..=12 {
                for event in events_at(second) {
                    sink(event)?;
                }
            }
            Ok(None)
        },
    )
    .unwrap();
    assert_eq!(with.safety_sha256, plain.safety_sha256);
    let text = std::fs::read_to_string(dir.join("memory-series.tsv")).unwrap();
    let mut lines = text.lines();
    assert_eq!(
        lines.next().unwrap(),
        "second\tholder\tstructure\treserved_bytes\tused_bytes\tlen_bytes"
    );
    let rows: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
    assert!(rows.iter().all(|r| r.len() == 6 && r[0] == "0"));
    let find = |name: &str| rows.iter().find(|r| r[2] == name).map(|r| r[3]);
    // Two native frames of 1920 x 1080 x 4 bytes, the display's and its second buffer.
    assert_eq!(
        find("command display native frame (Commands.native)"),
        Some("8294400")
    );
    assert_eq!(
        find("command display second buffer (Commands.back)"),
        Some("8294400")
    );
    for name in [
        "per-update records (Stepper.updates)",
        "recorder block buffer (DayRecorder.block)",
        "recorder track compressor (GzipWriter, fixed)",
        "input log compressor (GzipWriter, fixed)",
        "input log evidence compressor (GzipWriter, fixed)",
        "command samples (Commands.samples)",
    ] {
        assert!(find(name).is_some(), "{name}");
    }
    assert!(rows
        .iter()
        .any(|r| r[1] == "process" && r[2] == "VmRSS KiB"));
    assert!(rows.iter().any(|r| r[1] == "runtime"));
    let _ = std::fs::remove_dir_all(&dir);
}
