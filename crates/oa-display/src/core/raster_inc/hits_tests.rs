//! The room for the rows a band redraw visits.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::core::list::{
    begin_polyline_w, list_new, push_circle, push_line, push_rect, push_text, push_vertex,
    ListCaps, ALIGN_LEFT,
};
use crate::core::profile::brightness_new;
use crate::core::raster_cache::{raster_scratch_new, static_cache_new};
use crate::core::scene::view_new;

// Derivation: all five tables are full, every row is above the static layers and crosses the frame, and the
// rectangles, which have all of its height, change colour: the band is the frame and each table has a hit for
// every row it can hold, in the room made for them at the start.
// Break: reserve one hit less than the rows of a table; push each hit twice.
// REQ: OA-DSP-142
#[test]
fn a_band_that_hits_every_row_of_full_tables_needs_no_more_room() {
    const ROWS: usize = 5;
    let (width, height) = (100, 160);
    let spec = FrameSpec {
        width,
        height,
        stride: width * 4,
    };
    let caps = ListCaps {
        rects: ROWS,
        circles: ROWS,
        polylines: ROWS,
        poly_vertices: 2 * ROWS,
        lines: ROWS,
        texts: ROWS,
        text_bytes: ROWS,
    };
    let list = |colour| {
        let mut l = list_new(caps).unwrap();
        for _ in 0..ROWS {
            push_rect(&mut l, (0, 0), (1600, 2560), colour, 7).unwrap();
            push_circle(&mut l, (512, 512), 160, 4, 7).unwrap();
            begin_polyline_w(&mut l, 4, 7, 1).unwrap();
            push_vertex(&mut l, 0, 0).unwrap();
            push_vertex(&mut l, 1000, 1000).unwrap();
            push_line(&mut l, (0, 512), (1000, 512), 4, 7).unwrap();
            push_text(&mut l, (160, 320), 8, ALIGN_LEFT, 4, 7, "A").unwrap();
        }
        l
    };
    let key = StaticKey {
        spec,
        view: view_new(419_786_000, -879_048_000, 30.0, width, height).unwrap(),
        model: [7; 32],
    };
    let mut scratch = raster_scratch_new(&caps).unwrap();
    let mut cache = static_cache_new(&spec).unwrap();
    let mut inc = incremental_new(&caps, &spec).unwrap();
    let mut buf = vec![0u8; frame_len(&spec)];
    let mut draw = |colour, inc: &mut Incremental| {
        let mut caches = Caches {
            scratch: &mut scratch,
            cache: &mut cache,
            key: &key,
        };
        let full = brightness_new(100).unwrap();
        rasterize_incremental(&list(colour), &spec, &mut buf, &mut caches, inc, full).unwrap()
    };
    assert_eq!(draw(3, &mut inc), Drawn::Whole);
    let room = inc.hits.each_ref().map(Vec::capacity);
    assert_eq!(draw(5, &mut inc), Drawn::Rows { lo: 0, hi: 159 });
    assert_eq!(inc.hits.each_ref().map(Vec::len), [ROWS; TABLES]);
    assert_eq!(inc.hits.each_ref().map(Vec::capacity), room);
}
