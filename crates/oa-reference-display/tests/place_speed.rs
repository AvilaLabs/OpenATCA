//! How long the data blocks of one frame take to place, by the number of aircraft, on a screen of
//! 1,920 by 1,080 and of 3,840 by 2,160. A frame is the two passes the picture takes: the blocks,
//! then the blocks again once the warning text is drawn. The aircraft are scattered over the screen,
//! spread about the middle of the view or all on one point, and stand still or move by a pixel or more every frame.
//!
//! The table of times is printed and not judged. One load has a limit, which the `response-limit`
//! job holds (OA-REG-088). Both are run by hand or by that job, in release and without the
//! `test-support` feature, whose checks place every block twice:
//! `cargo test -p oa-reference-display --release --test place_speed -- --ignored`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod crowd;

use crowd::{scene, Crowd};
use oa_display::core::traffic::targets_columns;
use oa_reference_display::block_grid::{BlockGrid, BLOCK_GRID_TEXT_ENTRIES};
use oa_reference_display::declutter::{declutter_blocks, BlockCounts, BlockPass};
use std::io::Write;
use std::sync::Mutex;
use std::time::Instant;

/// Held by each test for its whole run: two at once would time each other.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const FRAMES: i32 = 15;
const HD: (u32, u32) = (1_920, 1_080);
const UHD: (u32, u32) = (3_840, 2_160);
const LOADS: [(usize, (u32, u32)); 7] = [
    (200, HD),
    (500, HD),
    (1_000, HD),
    (1_505, HD),
    (1_506, HD),
    (1_600, HD),
    (5_000, UHD),
];

/// The limit on the median frame of 1,000 aircraft at 1,920 by 1,080, microseconds. Ours: the
/// slowest of the four crowds took 7.3 ms on a GitHub runner, so a runner 2.7 times as slow
/// passes, and 81 ms before a pass went over to the table by the work it had done.
const LIMIT_US: u128 = 20_000;

/// The time of each frame in microseconds, shortest first, and the blocks the last one left out.
fn frames(crowd: Crowd, count: usize, size: (u32, u32), moving: bool) -> (Vec<u128>, usize) {
    let mut grid = BlockGrid::new(count, size.0, size.1, BLOCK_GRID_TEXT_ENTRIES).unwrap();
    let mut groups = Vec::new();
    let mut times = Vec::new();
    let mut left_out = 0;
    for frame in 0..FRAMES {
        let step = if moving { frame } else { 0 };
        let mut drawn = scene(crowd, count, size, step, 0);
        groups.clear();
        let start = Instant::now();
        for obstacle_start in [None, Some(drawn.warnings)] {
            let mut counts = BlockCounts::default();
            declutter_blocks(
                &mut drawn.list,
                &BlockPass {
                    projection: &drawn.projection,
                    targets: &targets_columns(&drawn.set),
                    symbol_only: &[],
                    spans: &drawn.spans,
                    obstacle_start,
                    obstacle_rects: 0..0,
                    keep_out: (0, 0),
                },
                &mut groups,
                &mut counts,
                &mut grid,
            )
            .unwrap();
            left_out = counts.not_placed;
        }
        times.push(start.elapsed().as_micros());
    }
    times.sort_unstable();
    (times, left_out)
}

/// The median and the longest frame, milliseconds.
fn millis(times: &[u128]) -> String {
    let text = |us: u128| format!("{}.{:02}", us / 1_000, us % 1_000 / 10);
    format!(
        "{} {}",
        text(times[times.len() / 2]),
        text(times[times.len() - 1])
    )
}

// Every load is placed and its times printed, one row for each: the median and the longest of 15
// frames, milliseconds, for each crowd standing still and moving.
// REQ: OA-REG-089
#[test]
#[ignore = "a measurement: run it alone, in release"]
fn the_time_to_place_the_blocks_of_a_frame_by_the_number_of_aircraft() {
    let _alone = ONE_AT_A_TIME.lock();
    // Straight to the stream: a test that passes does not show what it prints.
    let mut out = std::io::stderr().lock();
    writeln!(
        out,
        "place\tscreen\taircraft\tscattered, still\tscattered, moving\tspread, still\t\
         spread, moving\tpiled, still\tpiled, moving"
    )
    .unwrap();
    for (count, size) in LOADS {
        let mut row = format!("place\t{}x{}\t{count}", size.0, size.1);
        for crowd in [Crowd::Scattered, Crowd::Spread, Crowd::Piled] {
            for moving in [false, true] {
                let (times, left_out) = frames(crowd, count, size, moving);
                assert_eq!(times.len(), 15);
                assert!(left_out < count, "some block is placed");
                row = format!("{row}\t{}", millis(&times));
            }
        }
        writeln!(out, "{row}").unwrap();
    }
}

// Mutation killed: a pass that stays on the lists of symbols however long they are.
// Derivation: LIMIT_US, on the median of 15 frames of each crowd, standing still and moving.
// REQ: OA-REG-088, OA-REG-089
#[test]
#[ignore = "a limit on time: the response-limit job runs it, in release"]
fn the_blocks_of_1000_aircraft_at_1920x1080_are_placed_within_the_limit() {
    let _alone = ONE_AT_A_TIME.lock();
    let mut out = std::io::stderr().lock();
    let mut slowest = 0;
    for crowd in [Crowd::Spread, Crowd::Piled] {
        for moving in [false, true] {
            let (times, _) = frames(crowd, 1_000, HD, moving);
            writeln!(
                out,
                "place 1000 aircraft at 1920x1080, {crowd:?}, moving {moving}: median and longest {} ms",
                millis(&times)
            )
            .unwrap();
            slowest = slowest.max(times[times.len() / 2]);
        }
    }
    assert!(
        slowest <= LIMIT_US,
        "the median frame took {slowest} us, over the {LIMIT_US} us limit"
    );
}
