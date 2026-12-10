//! The stage-time statistics of the scale tool: nearest-rank p50 and p99, the maximum, the sum and
//! the share, on fixed inputs and at each boundary.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_measure::scale_stages::{
    outside_stages_ns, permille, stage_stats, stage_table, us_rounded, StageStats, OUTSIDE_STAGES,
    UNBRACKETED,
};
use oa_regional_session::scale_load::{LoadSpec, LoadVariant};
use oa_regional_session::scale_run::{Counters, FrameSample, RunConfig, RunResult};
use oa_regional_session::stage_clock::{STAGE_COUNT, STAGE_NAMES};

fn stats(p50: u64, p99: u64, max: u64, total: u64) -> StageStats {
    StageStats {
        p50_us: p50,
        p99_us: p99,
        max_us: max,
        total_us: total,
    }
}

// REQ: OA-REG-070

#[test]
fn scale_stage_stats_of_no_values_and_one_value() {
    assert_eq!(stage_stats(&[]), stats(0, 0, 0, 0));
    assert_eq!(stage_stats(&[7_000]), stats(7, 7, 7, 7));
}

// REQ: OA-REG-070

#[test]
fn scale_stage_stats_use_nearest_rank_at_each_boundary() {
    // Two values: rank ceil(2 * 50 / 100) = 1 and ceil(2 * 99 / 100) = 2.
    assert_eq!(stage_stats(&[9_000, 1_000]), stats(1, 9, 9, 10));
    // 1..=100 microseconds, unsorted: ranks 50 and 99, maximum 100.
    let mut v: Vec<u64> = (1..=100).map(|u| u * 1_000).collect();
    v.reverse();
    assert_eq!(stage_stats(&v), stats(50, 99, 100, 5_050));
    // 101 values: rank ceil(101 * 99 / 100) = 100, so p99 is 100 and the maximum 101.
    let v: Vec<u64> = (1..=101).map(|u| u * 1_000).collect();
    assert_eq!(stage_stats(&v), stats(51, 100, 101, 5_151));
    // 50 values: rank ceil(50 * 99 / 100) = 50, the maximum.
    let v: Vec<u64> = (1..=50).map(|u| u * 1_000).collect();
    assert_eq!(stage_stats(&v), stats(25, 50, 50, 1_275));
    // 51 values: rank ceil(51 * 99 / 100) = 51 as well, one rank under none.
    let v: Vec<u64> = (1..=51).map(|u| u * 1_000).collect();
    assert_eq!(stage_stats(&v), stats(26, 51, 51, 1_326));
}

// REQ: OA-REG-070

#[test]
fn scale_stage_stats_round_microseconds_half_up() {
    assert_eq!(us_rounded(0), 0);
    assert_eq!(us_rounded(499), 0);
    assert_eq!(us_rounded(500), 1);
    assert_eq!(us_rounded(1_499), 1);
    assert_eq!(us_rounded(1_500), 2);
    assert_eq!(us_rounded(u64::MAX), u64::MAX / 1_000);
    // The total rounds the sum, not each value: 3 x 400 ns is 1,200 ns, 1 us.
    assert_eq!(stage_stats(&[400, 400, 400]).total_us, 1);
    assert_eq!(stage_stats(&[400, 400, 400]).max_us, 0);
}

// REQ: OA-REG-070

#[test]
fn scale_stage_share_is_parts_per_thousand_rounded_down() {
    assert_eq!(permille(0, 0), 0);
    assert_eq!(permille(5, 0), 0);
    assert_eq!(permille(0, 10), 0);
    assert_eq!(permille(1, 1000), 1);
    assert_eq!(permille(1, 1001), 0);
    assert_eq!(permille(999, 1000), 999);
    assert_eq!(permille(1000, 1000), 1000);
    assert_eq!(permille(2, 3), 666);
    assert_eq!(permille(u64::MAX, u64::MAX), 1000);
}

fn sample(step_ns: u64, stage_ns: [u64; STAGE_COUNT]) -> FrameSample {
    FrameSample {
        second: 1,
        events: 0,
        step_ns,
        cpu_ns: 0,
        wait_ns: 0,
        ca_reference_ns: 0,
        ca_track_work_max: 0,
        stage_ns,
        pass_counts: Default::default(),
        shadow: Default::default(),
        peak_rss_kib: 0,
        tracks: 0,
        tentative: 0,
        displayed: 0,
        counters: Counters::default(),
    }
}

fn result_of(frames: Vec<FrameSample>) -> RunResult {
    RunResult {
        config: RunConfig {
            load: LoadSpec {
                seed: 1,
                aircraft: 1,
                variant: LoadVariant::Conus,
            },
            seconds: 2,
            warmup_s: 1,
            render: true,
            msaw: true,
            ca_reference: false,
        },
        profile_tracks: 1,
        frames,
        wall_s: 0.0,
        setup_s: 0.0,
        load_start: String::new(),
        load_end: String::new(),
        last_warning: String::new(),
    }
}

fn row<'a>(table: &'a str, name: &str) -> Vec<&'a str> {
    table
        .lines()
        .find(|l| l.split('\t').next() == Some(name))
        .expect("the stage row is in the table")
        .split('\t')
        .collect()
}

// REQ: OA-REG-070

#[test]
fn scale_stage_table_lists_each_stage_and_the_rest_of_the_step() {
    let warm = sample(9_000_000, [1_000_000; STAGE_COUNT]);
    let ramp = |unit: u64| {
        let mut out = [0u64; STAGE_COUNT];
        for (at, ns) in out.iter_mut().enumerate() {
            *ns = (at as u64 + 1) * unit;
        }
        out
    };
    let a = sample(1_000_000, ramp(1_000));
    let b = sample(2_000_000, ramp(10_000));
    let table = stage_table(&result_of(vec![warm, a, b]));
    // The warm-up frame is left out; the window total of the step is 3,000 us.
    assert_eq!(row(&table, "step, wall")[4], "3000");
    for (at, name) in STAGE_NAMES.iter().enumerate() {
        let cells = row(&table, name);
        assert_eq!(cells[4], ((at as u64 + 1) * 11).to_string(), "{name}");
        assert_eq!(
            cells[5],
            ((at as u64 + 1) * 11 * 1000 / 3000).to_string(),
            "{name}"
        );
    }
    // 1,000 us less the 561 us of the first frame's 33 stages (1 + 2 + ... + 33 us), and 2,000 us
    // less 5,610 us (the stages ran past the step: zero).
    let outside = row(&table, OUTSIDE_STAGES);
    assert_eq!(outside[4], "439");
    assert_eq!(outside[1], "0");
    assert_eq!(outside[3], "439");
    // Every stage is bracketed: no trailer, and the table ends the way the CI job reads it.
    assert!(!table.contains("not bracketed"));
    assert_eq!(UNBRACKETED.iter().count(), 0);
}

// REQ: OA-REG-070

#[test]
fn scale_stage_table_without_the_clock_has_no_stage_rows() {
    let table = stage_table(&result_of(vec![
        sample(1_000, [0; STAGE_COUNT]),
        sample(2_000, [0; STAGE_COUNT]),
        sample(3_000, [0; STAGE_COUNT]),
    ]));
    assert!(table.contains("step, wall\t"));
    assert!(!table.contains(OUTSIDE_STAGES));
    assert!(!table.contains("tracker advance"));
}

// REQ: OA-REG-070

#[test]
fn scale_outside_stages_is_the_step_less_the_stages_and_never_negative() {
    let mut stages = [0; STAGE_COUNT];
    stages[0] = 40;
    stages[7] = 2;
    assert_eq!(outside_stages_ns(&sample(100, stages)), 58);
    assert_eq!(outside_stages_ns(&sample(42, stages)), 0);
    assert_eq!(outside_stages_ns(&sample(41, stages)), 0);
    stages[3] = u64::MAX;
    assert_eq!(outside_stages_ns(&sample(100, stages)), 0);
}
