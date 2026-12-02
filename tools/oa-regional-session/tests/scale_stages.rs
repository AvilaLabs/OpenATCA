//! The stage-time statistics of the scale tool: nearest-rank p50 and p99, the maximum, the sum and
//! the share, on fixed inputs and at each boundary.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use oa_regional_session::scale_stages::{permille, stage_stats, us_rounded, StageStats};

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
