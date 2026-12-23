//! A crowd of aircraft with their data blocks as the traffic build draws them, for the tests of
//! the block placing: the callsign, the altitude, line 3 and the Mode A line, 14 px right of the
//! symbol and 30 px up, one row pitch (14 px) apart. A block is shortened by its last two rows, and
//! the places of the shortened block are the ones that are scored. The list is laid out here
//! because this crate names no geodesy crate, which the traffic build asks for.

use oa_display::core::list::{list_new, push_text, ListCaps, ALIGN_LEFT};
use oa_display::core::project::{project, projection_new, Projection};
use oa_display::core::traffic::{
    block_spans_from_rows, targets_new, targets_push, BlockSpans, Target, TargetSet, BLOCK_SIZE,
    IDENT_UNKNOWN, LAYER_BLOCK, MAX_TRAIL, NO_IDENT, NO_REACQ, NO_U16,
};
use oa_display::core::{interaction::LAYER_INTERACTION, palette, scene::LAYER_TEXT};
use oa_display::list::DisplayList;

/// The centre of the view, 1e-7 degree.
const CENTRE: (i32, i32) = (410_000_000, -870_000_000);
/// How far a scattered aircraft lies from it at most, north or south and east or west, 1e-7 degree:
/// 168 NM and 226 NM, which is most of an 800 by 600 screen and two thirds of a wide one.
const SCATTER_E7: (i32, i32) = (28_000_000, 50_000_000);
/// How far a spread aircraft lies from it at most, 1e-7 degree each way: the crowd takes a box of
/// 100 NM north to south and 76 NM east to west in a 180 NM view, 302 by 228 px of 1,920 by 1,080.
const SPREAD_E7: i32 = 1 << 23;
/// The rows of a block.
const ROWS: [&str; 4] = ["UAL1234", "270", "Z98 420", "MODE A 1200 AGE 3s"];
/// What one step moves an aircraft, 1e-7 degree: a pixel or more at every size used.
const STEP_E7: i32 = 60_000;

/// Where the aircraft are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crowd {
    /// Over most of the screen, where many blocks find a place.
    Scattered,
    /// About the middle of the view, each at a place of its own.
    Spread,
    /// All on one point.
    Piled,
}

/// The scene as the declutter pass takes it.
pub struct Scene {
    pub projection: Projection,
    pub list: DisplayList,
    pub set: TargetSet,
    pub spans: BlockSpans,
    /// The first of the warning rows, which come after the blocks.
    pub warnings: usize,
}

fn next(state: &mut u32) -> i32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    i32::try_from(*state >> 8).expect("24 bits")
}

/// A place at most `half` from none, either way.
fn within(state: &mut u32, half: i32) -> i32 {
    let at = (i64::from(next(state)) * i64::from(half)) >> 23;
    i32::try_from(at).expect("within twice the half") - half
}

/// `count` aircraft on a screen of `size`, `step` steps after the first frame (each aircraft
/// flies its own way), with `texts` map labels and as many rows of warning text about them.
pub fn scene(crowd: Crowd, count: usize, size: (u32, u32), step: i32, texts: usize) -> Scene {
    let projection =
        projection_new(CENTRE.0, CENTRE.1, 180.0, size.0, size.1, 0).expect("the view");
    let mut set = targets_new(count).expect("target slots");
    let mut list = list_new(ListCaps {
        lines: count,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: count * ROWS.len() + texts * 2,
        text_bytes: count * 40 + texts * 24,
    })
    .expect("list");
    let mut rows = Vec::with_capacity(count);
    let mut state = 12_345_u32;
    for index in 0..count {
        let half = match crowd {
            Crowd::Scattered => SCATTER_E7,
            Crowd::Spread => (SPREAD_E7, SPREAD_E7),
            Crowd::Piled => (0, 0),
        };
        let (north, east) = (within(&mut state, half.0), within(&mut state, half.1));
        let index = i32::try_from(index).expect("a small count");
        let target = Target {
            lat_e7: CENTRE.0 + north + step * STEP_E7 * (index % 3 - 1),
            lon_e7: CENTRE.1 + east + step * STEP_E7 * (index % 2 * 2 - 1),
            alt_ft: 27_000,
            addr: 0x0010_0000 + u32::try_from(index).expect("a small count"),
            ident_age_s: u32::MAX,
            r95_m: 500.0,
            trail: [(0, 0); MAX_TRAIL],
            callsign: *b"UAL1234\0",
            track_ddeg: NO_U16,
            gs_dkt: NO_U16,
            reacq_age_s: NO_REACQ,
            ident: NO_IDENT,
            flags: 0,
            vrate_fpm: 0,
            trail_len: 0,
            ident_state: IDENT_UNKNOWN,
            meas_age_s: 0,
        };
        targets_push(&mut set, &target).expect("a target");
        let (x, y) = project(&projection, target.lat_e7, target.lon_e7).expect("on the map");
        rows.push((list.texts.x.len(), ROWS.len()));
        for (row, text) in (0..).zip(ROWS) {
            let at = (x + 14 * 16, y - 30 * 16 + row * 14 * 16);
            push_text(
                &mut list,
                at,
                BLOCK_SIZE,
                ALIGN_LEFT,
                palette::TEXT,
                LAYER_BLOCK,
                text,
            )
            .expect("a block row");
        }
    }
    let mut text = |list: &mut DisplayList, (colour, layer, text): (u8, u8, &str)| {
        let mut inside = |pixels: u32| {
            let pixels = i32::try_from(pixels).expect("a screen");
            pixels / 4 + next(&mut state) % (pixels / 2)
        };
        let at = (inside(size.0) * 16, inside(size.1) * 16);
        push_text(list, at, 10, ALIGN_LEFT, colour, layer, text).expect("a text row");
    };
    for _ in 0..texts {
        text(&mut list, (palette::TEXT, LAYER_TEXT, "FIXLB"));
    }
    let warnings = list.texts.x.len();
    for _ in 0..texts {
        text(
            &mut list,
            (palette::ALERT, LAYER_INTERACTION, "TRAFFIC ALERT"),
        );
    }
    Scene {
        projection,
        list,
        set,
        spans: block_spans_from_rows(&rows),
        warnings,
    }
}
