//! Region redraw when only the key of the cached background changes.
#![allow(clippy::unwrap_used)]

use oa_display::core::profile::brightness_new;
use oa_display::core::raster::{frame_len, rasterize, FrameSpec};
use oa_display::core::raster_cache::{raster_scratch_new, static_cache_new, StaticKey};
use oa_display::core::raster_inc::{incremental_new, rasterize_incremental, Caches, Drawn};
use oa_display::list::{list_new, push_line, push_text, DisplayList, ListCaps, ALIGN_LEFT};
use oa_display::scene::view_new;

// Derivation: the same list under another key, as for another model of the airspace with the same lines: the
// background is not lent for that key, so the list is drawn whole, and the next change is a band again.
// Break: say a band was drawn when the background is not the one for the key.
// REQ: OA-DSP-142
#[test]
fn a_change_of_the_key_alone_draws_the_list_whole_to_the_same_pixels() {
    let (width, height) = (100, 160);
    let spec = FrameSpec {
        width,
        height,
        stride: width * 4,
    };
    let caps = ListCaps {
        lines: 1,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 1,
        text_bytes: 8,
    };
    let list = |word: &str| {
        let mut l = list_new(caps).unwrap();
        push_line(&mut l, (0, 0), (1600, 1920), 3, 1).unwrap();
        push_text(&mut l, (16, 640), 8, ALIGN_LEFT, 4, 7, word).unwrap();
        l
    };
    let key = |model| StaticKey {
        spec,
        view: view_new(419_786_000, -879_048_000, 30.0, width, height).unwrap(),
        model: [model; 32],
    };
    let mut scratch = raster_scratch_new(&caps).unwrap();
    let mut cache = static_cache_new(&spec).unwrap();
    let mut inc = incremental_new(&caps, &spec).unwrap();
    let mut buf = vec![0u8; frame_len(&spec)];
    let mut draw = |l: &DisplayList, key: &StaticKey| {
        let mut caches = Caches {
            scratch: &mut scratch,
            cache: &mut cache,
            key,
        };
        let full = brightness_new(100).unwrap();
        let drawn = rasterize_incremental(l, &spec, &mut buf, &mut caches, &mut inc, full).unwrap();
        let mut whole = vec![0u8; frame_len(&spec)];
        rasterize(l, &spec, &mut whole).unwrap();
        assert!(buf == whole);
        drawn
    };
    assert_eq!(draw(&list("A"), &key(7)), Drawn::Whole);
    assert_eq!(draw(&list("B"), &key(8)), Drawn::Whole);
    assert!(matches!(draw(&list("C"), &key(8)), Drawn::Rows { .. }));
}
