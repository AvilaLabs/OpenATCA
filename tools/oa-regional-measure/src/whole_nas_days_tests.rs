//! Two days as one session (row w2-66): a synthetic fixture whose days meet at midnight.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use crate::whole_nas::{run_whole_nas_days_with_plans, WholeNasConfig, WholeNasRun};
use crate::whole_nas_commands::CommandConfig;
use crate::whole_nas_pace::sample_margin_ns;
use oa_regional_input::recordings::test_support::{adsb_frame, encode_adsb_frame, valid_adsb_row};
use std::io::Write;
use std::path::{Path, PathBuf};

const SECOND: i64 = 1_000_000_000;
const DAY: i64 = 86_400 * SECOND;
/// 8 Dec 2026 00:00 UTC.
const DAY_8: i64 = 1_796_688_000 * SECOND;
const AIRCRAFT: u32 = 10;

/// A clip of `seconds` frames, one a second from `first_ns`, each with ten aircraft that keep
/// flying east at the 450 knots the rows state across the seam: 27,900 in the longitude (1e-7
/// degrees) for each second since `DAY_8 + DAY - 20 s`, each on its own parallel 0.1 degree from
/// the next, so a frame of the second day continues the first's.
fn write_clip(path: &Path, window: (i64, i64), first_ns: i64, seconds: i64) {
    let mut file = std::fs::File::create(path).unwrap();
    for n in 0..seconds {
        let time = first_ns + n * SECOND;
        // Clamped: the fixture of the refusals puts a clip a day away, and it is never run.
        let steps = i32::try_from(((time - (DAY_8 + DAY - 20 * SECOND)) / SECOND).clamp(-100, 100))
            .unwrap();
        let rows: Vec<_> = (0..AIRCRAFT)
            .map(|a| {
                valid_adsb_row(
                    time,
                    0xA0_0000 + a,
                    419_000_000 + 1_000_000 * i32::try_from(a).unwrap(),
                    -873_000_000 + 27_900 * steps,
                )
            })
            .collect();
        let frame = adsb_frame(1, 0, u64::try_from(n + 1).unwrap(), time, None, 0, &rows).unwrap();
        file.write_all(&encode_adsb_frame(&frame).unwrap()).unwrap();
    }
    file.sync_all().unwrap();
    let source = format!(
        "oa-adsb-clip source\nwindow_from_unix_ns: {}\nwindow_to_unix_ns: {}\n",
        window.0, window.1
    );
    let mut name = path.as_os_str().to_os_string();
    name.push(".source");
    std::fs::write(PathBuf::from(name), source).unwrap();
}

/// The last `before` seconds of 8 Dec and the first `after` seconds of 9 Dec, in `dir`.
fn two_days(dir: &Path, before: i64, after: i64) -> [PathBuf; 2] {
    std::fs::create_dir_all(dir).unwrap();
    let a = dir.join("zjx-2026.12.08.oaf");
    let b = dir.join("zjx-2026.12.09.oaf");
    write_clip(
        &a,
        (DAY_8, DAY_8 + DAY),
        DAY_8 + DAY - before * SECOND,
        before,
    );
    write_clip(&b, (DAY_8 + DAY, DAY_8 + 2 * DAY), DAY_8 + DAY, after);
    [a, b]
}

fn run(
    clips: &[PathBuf],
    to_s: Option<i64>,
    commands: Option<CommandConfig>,
    pace: bool,
) -> WholeNasRun {
    let config = WholeNasConfig {
        pace,
        safety_digest: true,
        commands,
        to_s,
        ..WholeNasConfig::default()
    };
    run_whole_nas_days_with_plans(&config, clips, &[], None).unwrap()
}

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-days-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

// Derivation: 12 s of the first day and 12 s of the second make 24 updates, seconds 0 to 23 with
// no second missing, so the clock is the first receipt's and runs on through the midnight
// (updates 12 and later are the second day's). The ten aircraft fly on across the seam, so the
// tracks the first day built are still there in the first update after it: 10 tracks in
// update 11 and again in update 12, and the run's digest differs from the second day run alone,
// which starts with none. Run to second 12 (the seam), the digest is that of the first day run
// alone: nothing the second day holds changes what was drawn before it.
// REQ: OA-REG-097
#[test]
fn two_consecutive_days_are_one_session_with_one_clock_across_midnight() {
    let dir = temp("clock");
    let [a, b] = two_days(&dir, 12, 12);
    let both = run(&[a.clone(), b.clone()], None, None, false);
    let seconds: Vec<u32> = both.updates.iter().map(|u| u.second).collect();
    assert_eq!(seconds, (0..24).collect::<Vec<u32>>());
    let series: Vec<u32> = both.updates.iter().map(|u| u.tracks).collect();
    assert_eq!(
        both.updates[11].tracks,
        u32::try_from(AIRCRAFT).unwrap(),
        "{series:?} {:?}",
        both.summary.as_ref().map(|s| (
            s.normalized_events,
            s.quarantine_rows,
            s.manual_handling_required,
            s.unprocessed_frames,
            s.source_counts
        ))
    );
    assert_eq!(both.updates[12].tracks, u32::try_from(AIRCRAFT).unwrap());
    let first_day = run(&[a.clone()], None, None, false);
    let second_day = run(&[b], None, None, false);
    assert_eq!(first_day.updates.len(), 12);
    let to_seam = run(&[a, dir.join("zjx-2026.12.09.oaf")], Some(12), None, false);
    assert_eq!(
        to_seam.safety_sha256, first_day.safety_sha256,
        "the prefix is the first day"
    );
    assert_ne!(both.safety_sha256, second_day.safety_sha256);
    assert_ne!(both.safety_sha256, first_day.safety_sha256);
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a command every 2 s through 24 s of paced run delivers 11 commands (the first at
// about 2 s); six of them are before the seam at second 12 and the rest after it. They go through
// one input log and one entry audit chain, which is read from its first record to the last the
// runtime wrote (a break, or a second genesis at the seam, fails the read), so the chain holds
// records of both days, and no update misses its deadline at or after the seam.
// REQ: OA-REG-097
#[test]
fn the_commands_the_log_and_the_audit_chain_run_straight_through_the_seam() {
    let dir = temp("commands");
    let [a, b] = two_days(&dir, 12, 12);
    let commands_dir = dir.join("commands");
    std::fs::create_dir_all(&commands_dir).unwrap();
    let run = run(
        &[a, b],
        None,
        Some(CommandConfig {
            dir: commands_dir,
            seed: 5,
            every_s: 2,
            group_commit: true,
        }),
        true,
    );
    let commands = run.commands.as_ref().unwrap();
    let seam_ns = 12 * 1_000_000_000u64;
    assert!(
        !commands.samples.is_empty(),
        "no commands: {} {:?}",
        commands.log_line,
        commands.stats.count()
    );
    let before = commands
        .delivered_ns
        .iter()
        .filter(|d| **d < seam_ns)
        .count();
    let after = commands
        .delivered_ns
        .iter()
        .filter(|d| **d >= seam_ns)
        .count();
    assert!(
        before >= 4 && after >= 4,
        "{before} before the seam and {after} after"
    );
    assert_eq!(commands.audit_error, "");
    assert!(
        commands.audit_records >= 3,
        "{} audit records",
        commands.audit_records
    );
    assert!(
        !commands.log_line.contains("STOPPED"),
        "{}",
        commands.log_line
    );
    for update in run
        .updates
        .iter()
        .filter(|u| u.second >= 10 && u.second <= 14)
    {
        assert!(
            sample_margin_ns(update) >= 0,
            "second {} missed its deadline",
            update.second
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// Derivation: a day left out leaves a gap of 86,400 s between the first and the third cut, and
// the same cut twice overlaps by its whole day; each is refused, naming both clips, before any
// update is run.
// REQ: OA-REG-097
#[test]
fn days_with_a_gap_or_an_overlap_are_refused_before_the_run_starts() {
    let dir = temp("refused");
    let [a, b] = two_days(&dir, 4, 4);
    let c = dir.join("zjx-2026.12.10.oaf");
    write_clip(&c, (DAY_8 + 2 * DAY, DAY_8 + 3 * DAY), DAY_8 + 2 * DAY, 4);
    let config = WholeNasConfig::default();
    let gap = run_whole_nas_days_with_plans(&config, &[a.clone(), c], &[], None)
        .err()
        .unwrap();
    assert!(
        gap.contains("zjx-2026.12.08.oaf") && gap.contains("zjx-2026.12.10.oaf"),
        "{gap}"
    );
    assert!(gap.contains("gap"), "{gap}");
    let overlap = run_whole_nas_days_with_plans(&config, &[a.clone(), a], &[], None)
        .err()
        .unwrap();
    assert!(overlap.contains("overlap"), "{overlap}");
    let _ = b;
    let _ = std::fs::remove_dir_all(&dir);
}
