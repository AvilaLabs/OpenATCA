//! The replay's raster draws the static map from a cached background and must give exactly the
//! pixels and digest of drawing the whole list: over views, layer sets and traffic levels,
//! including no traffic and a full scope; and it must redraw the background when the view
//! changes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use oa_display::raster::{frame_digest, rasterize};
use oa_scope_replay::frame::{
    replay_build, replay_checkpoint, replay_new, replay_raster, replay_release_static_cache,
    replay_static_cache_bytes, replay_static_cache_stats, Replay,
};
use oa_scope_replay::rows::Callsigns;

/// Builds and draws one frame, and checks the pixels and digest against the uncached raster of
/// the same list.
fn frame_matches(r: &mut Replay, store: &oa_scope_replay::rows::RowStore, t: i64) {
    replay_build(r, store, &Callsigns::default(), t, "CACHE TEST").unwrap();
    replay_raster(r).unwrap();
    let mut whole = vec![0u8; r.buf.len()];
    rasterize(&r.list, &r.spec, &mut whole).unwrap();
    assert_eq!(r.buf, whole);
    assert_eq!(
        frame_digest(&r.spec, &r.buf).unwrap(),
        frame_digest(&r.spec, &whole).unwrap()
    );
}

// REQ: OA-DSP-113
#[test]
fn replay_frames_equal_the_uncached_raster_over_views_layers_and_traffic() {
    let model = busy_model(400, 300, 11);
    let mut r = replay_new(model, &config(640, 480, 80.0, 400)).unwrap();
    let levels = [0usize, 1, 25, 400, 3, 0];
    let stores: Vec<_> = levels
        .iter()
        .enumerate()
        .map(|(i, &n)| traffic(n, 1_200_000, 7 + i as u64))
        .collect();
    let views = [
        (ORD.0, ORD.1, 80.0),
        (ORD.0 + 400_000, ORD.1 - 300_000, 40.0),
        (ORD.0, ORD.1, 250.0),
    ];
    let mut frames = 0;
    for (lat, lon, range) in views {
        for mask in 0..8u32 {
            let mut view =
                oa_display::scene::view_new(lat, lon, range, r.cfg.width, r.cfg.height).unwrap();
            let flags = [
                &mut view.layers.own_boundary,
                &mut view.layers.high_airways,
                &mut view.layers.rings,
            ];
            for (bit, f) in flags.into_iter().enumerate() {
                *f = mask & (1 << bit) != 0;
            }
            r.view = view;
            for store in &stores {
                frame_matches(&mut r, store, T0);
                frames += 1;
            }
        }
    }
    assert_eq!(frames, 144);
    let stats = replay_static_cache_stats(&r);
    // One redraw per view and layer set; every other frame reused the background.
    assert_eq!(stats.misses, 24);
    assert_eq!(stats.hits, 144 - 24);
    assert_eq!(stats.bypassed, 0);
}

// REQ: OA-DSP-113
#[test]
fn a_full_scope_and_an_empty_scope_match_and_a_checkpoint_starts_cold() {
    let mut r = replay_new(busy_model(300, 200, 3), &config(800, 600, 120.0, 2000)).unwrap();
    let full = traffic(2000, 1_500_000, 5);
    let none = traffic(0, 1_000, 1);
    for store in [&full, &none, &full, &full, &none] {
        frame_matches(&mut r, store, T0);
    }
    let before = replay_static_cache_stats(&r);
    assert_eq!((before.misses, before.hits), (1, 4));
    let mut copy = replay_checkpoint(&r).unwrap();
    frame_matches(&mut copy, &none, T0);
    frame_matches(&mut copy, &none, T0);
    let after = replay_static_cache_stats(&copy);
    assert_eq!((after.misses, after.hits), (1, 1));
    assert_eq!(copy.buf, r.buf);
}

// REQ: OA-DSP-113
#[test]
fn the_background_is_one_frame_and_a_released_cache_draws_whole() {
    let mut r = replay_new(busy_model(50, 40, 1), &config(320, 240, 60.0, 10)).unwrap();
    assert_eq!(replay_static_cache_bytes(&r), 320 * 4 * 240);
    let store = traffic(5, 500_000, 2);
    frame_matches(&mut r, &store, T0);
    replay_release_static_cache(&mut r).unwrap();
    assert_eq!(replay_static_cache_bytes(&r), 0);
    frame_matches(&mut r, &store, T0);
    let stats = replay_static_cache_stats(&r);
    assert_eq!(stats.bypassed, 1);
}

// REQ: OA-DSP-113
#[test]
fn every_view_change_that_moves_the_map_redraws_the_background() {
    let mut r = replay_new(busy_model(200, 100, 9), &config(400, 300, 60.0, 20)).unwrap();
    let store = traffic(10, 500_000, 4);
    frame_matches(&mut r, &store, T0);
    frame_matches(&mut r, &store, T0);
    assert_eq!(replay_static_cache_stats(&r).misses, 1);
    let mut last = 1;
    type Change = fn(&mut Replay);
    let changes: [(&str, Change); 5] = [
        ("range", |r| {
            r.view = oa_display::scene::view_new(ORD.0, ORD.1, 90.0, 400, 300).unwrap();
        }),
        ("centre", |r| {
            r.view = oa_display::scene::view_new(ORD.0 + 1, ORD.1, 90.0, 400, 300).unwrap();
        }),
        ("layer set", |r| r.view.layers.fixes = false),
        ("fix threshold", |r| r.view.fix_max_nm = 1.0),
        ("label threshold", |r| r.view.label_max_nm = 1.0),
    ];
    for (what, change) in changes {
        change(&mut r);
        frame_matches(&mut r, &store, T0);
        last += 1;
        assert_eq!(replay_static_cache_stats(&r).misses, last, "{what}");
        frame_matches(&mut r, &store, T0);
        assert_eq!(replay_static_cache_stats(&r).misses, last, "{what} settles");
    }
}

// REQ: OA-DSP-113
#[test]
fn a_replaced_list_is_drawn_whole_until_the_row_order_is_fitted_to_it() {
    use oa_display::list::{list_new, push_line, ListCaps};
    use oa_scope_replay::frame::replay_fit_raster_scratch;
    let mut r = replay_new(busy_model(30, 20, 2), &config(320, 240, 60.0, 4)).unwrap();
    let mut caps: ListCaps = r.list.caps;
    let old_rows = caps.lines + caps.rects + caps.circles + caps.polylines + caps.texts;
    caps.lines += 50_000;
    r.list = list_new(caps).unwrap();
    let store = traffic(2, 100_000, 6);
    let rows_over = |r: &mut Replay| {
        replay_build(r, &store, &Callsigns::default(), T0, "FIT").unwrap();
        // One more line row than the old row order holds.
        let rows = r.list.lines.x0.len()
            + r.list.rects.x0.len()
            + r.list.circles.x.len()
            + r.list.polylines.start.len()
            + r.list.texts.x.len();
        let extra = old_rows - rows + 1;
        for k in 0..extra as i32 {
            push_line(&mut r.list, (k, 0), (k, 900), 3, 12).unwrap();
        }
        replay_raster(r).unwrap();
        let mut whole = vec![0u8; r.buf.len()];
        rasterize(&r.list, &r.spec, &mut whole).unwrap();
        assert_eq!(r.buf, whole);
    };
    rows_over(&mut r);
    let stats = replay_static_cache_stats(&r);
    assert_eq!((stats.bypassed, stats.misses), (1, 0));
    replay_fit_raster_scratch(&mut r).unwrap();
    rows_over(&mut r);
    let stats = replay_static_cache_stats(&r);
    assert_eq!((stats.bypassed, stats.misses), (1, 1));
}
