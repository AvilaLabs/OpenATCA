//! Seventh-train mutant closers for the recovery measurement (OA-REG-079).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use crate::scale_load::LoadSpec;

fn config(aircraft: usize, warmup_s: u32, seconds: u32) -> RunConfig {
    RunConfig {
        load: LoadSpec {
            seed: 7,
            aircraft,
            variant: LoadVariant::Conus,
        },
        seconds,
        warmup_s,
        render: false,
        msaw: false,
        ca_reference: false,
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("oa-recovery7-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    dir
}

// Derivation: cutoff 3 is at 3 s: 3000 ms of wall clock and 3,000,000,000 ns of monotonic clock;
// cutoff 1 is 1000 ms and 1,000,000,000 ns.
// REQ: OA-REG-079
#[test]
fn the_log_stamps_each_cutoff_at_whole_seconds() {
    assert_eq!(
        second_stamp(3),
        Stamp {
            wall_ms: 3_000,
            monotonic_ns: 3_000_000_000
        }
    );
    assert_eq!(
        second_stamp(1),
        Stamp {
            wall_ms: 1_000,
            monotonic_ns: 1_000_000_000
        }
    );
}

// REQ: OA-REG-079
#[test]
fn the_first_frame_answer_is_the_replays_wall_time_and_the_record_it_ended_at() {
    let dir = scratch("first-frame");
    let log = dir.join("session.oalog");
    record(&config(30, 2, 3), &log).unwrap();
    let (mut file, _) = oa_sealed::open_regular(&evidence_path(&log)).unwrap();
    let mut live = String::new();
    file.read_to_string(&mut live).unwrap();
    drop(file);
    let index = first_frame_index(&live).unwrap();
    let mut seen = Vec::new();
    let mut spawn = |prefix: &Path| {
        seen.push(prefix.to_owned());
        Ok((
            ChildReport {
                setup_ns: 1,
                replay_ns: 2,
                answer: "ok".to_owned(),
                matched: true,
            },
            4_242,
        ))
    };
    let got = first_frame(&log, &dir, &mut spawn).unwrap();
    assert_eq!(
        got,
        (4_242, format!("record {index}, runtime setup included"))
    );
    assert_eq!(seen, [dir.join("first-frame.oalog")]);
    // The prefix files are gone after a match.
    assert!(!dir.join("first-frame.oalog").exists());
    // A replay that differs is an error naming its answer.
    let mut differs = |_: &Path| {
        Ok((
            ChildReport {
                setup_ns: 1,
                replay_ns: 2,
                answer: "record 0 differs".to_owned(),
                matched: false,
            },
            1,
        ))
    };
    assert_eq!(
        first_frame(&log, &dir, &mut differs).unwrap_err(),
        "the first-frame replay differs: record 0 differs"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
