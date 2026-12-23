//! Every block stays in its place wherever a pass goes over from the lists of symbols to their
//! table: the same crowds placed with the change forced at the first, a middle and the last block,
//! with none, with the table from the start and as the product runs, against the exhaustive placer.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

#[path = "../tests/crowd/mod.rs"]
mod crowd;

use crate::block_grid::{BlockGrid, BLOCK_GRID_TEXT_ENTRIES};
use crate::declutter::{declutter_blocks, BlockCounts, BlockPass};
use crowd::{scene, Crowd};
use oa_display::core::font::TextBounds;
use oa_display::core::traffic::targets_columns;
use oa_display::list::DisplayList;

/// How the blocks are placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// Every obstacle tested in turn.
    Exhaustive,
    /// The table built with the pass.
    Table,
    /// The table built before the block of this number.
    At(usize),
    /// As the product does.
    Product,
}

/// What a pass left: the labels it yielded, its counts, the list, each group's address, first row
/// and bounds, and the places kept for the next frame.
type Left = (
    usize,
    BlockCounts,
    DisplayList,
    Vec<(u32, u32, TextBounds)>,
    Vec<(u32, u8)>,
);

/// Three passes over each of `frames` frames, the aircraft moving between them, and how many
/// passes went over to the table.
fn passes(
    how: How,
    crowd: Crowd,
    count: usize,
    size: (u32, u32),
    frames: i32,
) -> (Vec<Left>, usize) {
    let mut grid = BlockGrid::new(count, size.0, size.1, BLOCK_GRID_TEXT_ENTRIES).unwrap();
    grid.exhaustive = how == How::Exhaustive;
    // The product's way is the grid as it is made, with nothing set.
    match how {
        How::Exhaustive | How::Table => grid.always_table = true,
        How::At(block) => grid.switch_at = Some(block),
        How::Product => {}
    }
    let mut groups = Vec::new();
    let mut left = Vec::new();
    for step in 0..frames {
        let mut drawn = scene(crowd, count, size, step, 24);
        groups.clear();
        for obstacle_start in [None, Some(drawn.warnings), Some(drawn.warnings)] {
            let mut counts = BlockCounts::default();
            let yielded = declutter_blocks(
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
            left.push((
                yielded,
                counts,
                drawn.list.clone(),
                groups
                    .iter()
                    .map(|g| (g.address, g.start, g.original))
                    .collect(),
                grid.prev_places.clone(),
            ));
        }
    }
    (left, grid.switches)
}

// Mutation killed: a symbol counted in the lists and the table or in neither after the change, a
// table or a block's kept places taken as those of other symbols, the change made again in every
// pass (its table not kept), and the table built with the pass where the product starts on lists.
// Derivation: the lists and the table hold the same symbols, so the places, the rows, the counts and
// the labels yielded are those of the exhaustive placement whichever block the change comes before.
// The symbols move between two frames and not between the three passes of one, so a change forced
// at a block is made once a frame and the table then kept. 200 and 1,000 blocks at 1,920 by 1,080
// and 300 at 800 by 600 cover under a quarter of the frame (365 and 1,506 do), so the product starts on
// the lists.
// REQ: OA-REG-019, OA-REG-089
#[test]
fn every_block_keeps_its_place_wherever_a_pass_goes_over_to_the_table() {
    let (mut placed, mut left_out, mut shortened) = (0, 0, 0);
    for (count, size, frames) in [
        (200, (1_920, 1_080), 2),
        (300, (800, 600), 2),
        (1_000, (1_920, 1_080), 1),
    ] {
        for crowd in [Crowd::Scattered, Crowd::Spread, Crowd::Piled] {
            let (want, _) = passes(How::Exhaustive, crowd, count, size, frames);
            let frames_done = want.len() / 3;
            // Where the walks are surely long enough for the product to go over.
            let crowded = count == 1_000 && crowd != Crowd::Scattered;
            for (how, switches) in [
                (How::At(0), Some(frames_done)),
                (How::At(count / 2), Some(frames_done)),
                (How::At(count - 1), Some(frames_done)),
                (How::At(usize::MAX), Some(0)),
                (How::Table, Some(0)),
                (How::Product, crowded.then_some(frames_done)),
            ] {
                let (got, made) = passes(how, crowd, count, size, frames);
                assert_eq!(got.len(), want.len());
                for (pass, (got, want)) in got.iter().zip(&want).enumerate() {
                    let at = format!("{how:?}, {crowd:?}, {count} aircraft, pass {pass}");
                    assert_eq!(got.0, want.0, "yielded: {at}");
                    assert_eq!(got.1, want.1, "counts: {at}");
                    assert_eq!(got.3, want.3, "groups: {at}");
                    assert_eq!(got.4, want.4, "kept places: {at}");
                    assert!(got.2 == want.2, "display list: {at}");
                }
                if let Some(switches) = switches {
                    assert_eq!(made, switches, "{how:?}, {crowd:?}, {count} aircraft");
                }
            }
            for (_, counts, _, groups, _) in &want {
                placed += groups.len() - counts.not_placed;
                left_out += counts.not_placed;
                shortened += counts.decluttered;
            }
        }
    }
    // The crowds reach every end a block can have.
    assert!(
        placed > 1_000 && left_out > 1_000 && shortened > 100,
        "{placed} {left_out} {shortened}"
    );
}
