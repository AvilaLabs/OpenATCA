//! Commands through a paced run (row w2-66).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::CommandConfig;
use crate::input::NormalizedEvent;
use crate::recordings_stream::NormalizedStreamSummary;
use crate::scale_load::{LoadSpec, LoadVariant, ScaleLoad};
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
    let _alone = crate::whole_nas_step_io_tests::one_paced_run();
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

// Derivation: nobody is at the picture of a load, so its log waits for the disk, on a writer thread or
// beside the step.
// REQ: OA-REG-115
#[test]
fn the_log_of_a_load_waits_for_the_disk() {
    use oa_regional_session::durable_sync::Pacing;
    let dir = std::env::temp_dir().join(format!("oa-load-side-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (group_commit, side) in [(true, Some(Pacing::Unpaced)), (false, None)] {
        let path = dir.join(format!("{group_commit}.log"));
        let mut log = super::FileLog::create(&path, [0; 32]).unwrap();
        super::drive_log(&mut log, group_commit);
        assert_eq!(log.pacing(), side, "group commit: {group_commit}");
        let _ = log.finish();
    }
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
    let unpacked = |name: &str| {
        // seal-allow: test reads a track file it wrote in its temp dir
        let bytes = std::fs::read(dir.join(name)).unwrap();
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
        raw
    };
    let raw = unpacked("tracks-0000.bin.gz");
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
    // The records of the updates are in updates.csv, written as the run went (the run keeps none).
    assert_eq!(blocks as u64, with.stats.count());
    assert!(with.updates.is_empty());
    // seal-allow: test reads the updates file it wrote in its temp dir
    let csv = std::fs::read_to_string(dir.join("updates.csv")).unwrap();
    let rows: Vec<Vec<&str>> = csv
        .lines()
        .skip(1)
        .map(|l| l.split(',').collect())
        .collect();
    let live: Vec<usize> = rows.iter().map(|r| r[2].parse().unwrap()).collect();
    assert_eq!(tracks, live);
    // And beside each record the two velocities of its row.
    let own = unpacked("own-velocity-0000.bin.gz");
    assert_eq!(own.len(), 8 * live.iter().sum::<usize>());
    let seconds: Vec<u32> = rows.iter().map(|r| r[0].parse().unwrap()).collect();
    assert_eq!(indexes, seconds);
    // seal-allow: test reads the alerts file it wrote in its temp dir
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
            group_commit: true,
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
    // seal-allow: test reads the memory series it wrote in its temp dir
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
        "per-update records not yet written (Stepper.updates)",
        "per-update histograms (Stepper.stats, fixed)",
        "recorder block buffer (DayRecorder.block)",
        "recorder track compressor (GzipWriter, fixed)",
        "input log compressor (GzipWriter, fixed)",
        "input log evidence compressor (GzipWriter, fixed)",
        "command samples not yet written (Commands.samples)",
        "command histograms (Commands.stats, fixed)",
    ] {
        assert!(find(name).is_some(), "{name}");
    }
    assert!(rows
        .iter()
        .any(|r| r[1] == "process" && r[2] == "VmRSS KiB"));
    assert!(rows.iter().any(|r| r[1] == "runtime"));
    let _ = std::fs::remove_dir_all(&dir);
}

// REQ: OA-REG-097
#[test]
fn the_command_figures_are_the_same_size_after_many_commands_and_match_the_records() {
    use crate::scale_response::{stats, Kind, Sample, KINDS};
    use crate::whole_nas_commands::CommandStats;
    let sample = |kind: Kind, n: u64| Sample {
        kind,
        wait_ns: 100_000 + n * 1_000,
        compute_ns: 2_000_000 + n * 17_000,
        present_ns: 500_000 + n * 3_000,
        seen: n % 97 != 0,
        shown: String::new(),
        expected: String::new(),
        why: String::new(),
        inputs: Vec::new(),
    };
    let samples: Vec<Sample> = (0..2_000u64)
        .map(|n| sample(KINDS[(n % 4) as usize], n % 300))
        .collect();
    let summary = CommandStats::from_samples(&samples);
    let size = summary.bytes();
    let mut more = summary.clone();
    for n in 0..100_000u64 {
        more.add(&sample(KINDS[(n % 4) as usize], n % 300));
    }
    assert_eq!(more.bytes(), size);
    assert_eq!(more.count(), 102_000);
    for kind in KINDS {
        let want = stats(&samples, kind);
        let got = summary.kind(kind);
        assert_eq!((got.count, got.not_seen), (want.count, want.not_seen));
        assert_eq!(got.max_ns, want.max_ns);
        assert_eq!(got.screen_max_ns, want.screen_max_ns);
        // Under 100 ms a time is kept to 10 microseconds.
        for (a, b) in [
            (got.median_ns, want.median_ns),
            (got.p95_ns, want.p95_ns),
            (got.screen_p95_ns, want.screen_p95_ns),
            (got.compute_median_ns, want.compute_median_ns),
        ] {
            assert!(a.abs_diff(b) <= 5_000, "{a} {b}");
        }
    }
}

// Derivation: a paced run of 12 s with a command every 2 s delivers commands at about 2, 4, 6, 8
// and 10 s, numbered from 1 and taking the kinds in the order refused, display-only, audited,
// query, so the audited one is the third (and the seventh, which the run is too short to reach).
// With the sync left to the writer its first display is the recording mark, which says it is not
// accepted and carries no result, and it is shown as accepted once its record is on disk: one
// acceptance time for each audited command, more than nothing.
// REQ: OA-REG-097
#[test]
fn an_audited_command_is_first_shown_as_recording_and_then_as_accepted() {
    use crate::scale_response::Kind;
    let dir = std::env::temp_dir().join(format!("oa-commands-recording-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = run(Some(CommandConfig {
        dir: dir.clone(),
        seed: 3,
        every_s: 2,
        group_commit: true,
    }));
    let commands = run.commands.unwrap();
    let audited: Vec<_> = commands
        .samples
        .iter()
        .filter(|s| s.kind == Kind::Audited)
        .collect();
    assert!(!audited.is_empty(), "{} commands", commands.samples.len());
    for sample in &audited {
        let shown = &sample.shown;
        assert!(
            shown.ends_with(crate::input_log_file::RECORDING_MARK),
            "{shown}"
        );
        assert!(
            !shown.contains("ACCEPTED AUDIT") && !shown.contains("REFUSED"),
            "{shown}"
        );
    }
    assert_eq!(commands.accepts.len(), audited.len());
    assert!(commands.accepts.iter().all(|a| *a > 0));
    assert!(commands.audited_split.contains("step waiting for the sync"));
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: the response part has two limits. Ten audited commands with a first display of 5 ms
// and an acceptance of 1,999 ms pass; the same with one acceptance of 2,000 ms (every one at that,
// so the 95th percentile is) fail, and so do those with a first display at 250 ms (the p95 of ten
// equal ones is that time with the flip bound, which is added: 249 ms plus the 16.7 ms bound is over).
// A run with no acceptance (the sync beside the step) is judged on the first display alone. The
// report names both limits and the acceptance figures.
// REQ: OA-REG-097
#[test]
fn the_response_part_has_a_limit_on_the_first_display_and_one_on_acceptance() {
    use crate::scale_response::{Kind, Sample, KINDS};
    use crate::whole_nas_commands::{passes, report_lines, CommandStats, CommandsRun};
    let sample = |kind: Kind, compute_ms: u64| Sample {
        kind,
        wait_ns: 0,
        compute_ns: compute_ms * 1_000_000,
        present_ns: 0,
        seen: true,
        shown: String::new(),
        expected: String::new(),
        why: String::new(),
        inputs: Vec::new(),
    };
    let made = |first_ms: u64, accept_ms: u64| {
        let samples: Vec<Sample> = (0..40).map(|n| sample(KINDS[n % 4], first_ms)).collect();
        CommandsRun {
            stats: CommandStats::from_samples(&samples),
            samples,
            delivered_ns: Vec::new(),
            log_bytes: 0,
            audit_bytes: 0,
            every_s: 10,
            log_line: String::new(),
            audited_split: String::new(),
            accepts: vec![accept_ms * 1_000_000; 10],
            audit_records: 0,
            audit_error: String::new(),
        }
    };
    assert!(passes(&made(5, 1_900)));
    assert!(!passes(&made(5, 2_000)), "an acceptance at the limit fails");
    assert!(
        !passes(&made(249, 1_900)),
        "a first display over the limit fails"
    );
    let mut none = made(5, 0);
    none.accepts.clear();
    assert!(passes(&none));
    let text = report_lines(&made(5, 1_900));
    assert!(text.contains("audited acceptance\t10\tcommands"), "{text}");
    assert!(text.contains("under 2000 ms, a limit of ours"), "{text}");
    assert!(text.contains("under 250 ms"), "{text}");
}
