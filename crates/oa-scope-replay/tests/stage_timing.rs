//! Stage times of one scope frame at 10,000 aircraft, before and after the static-map cache:
//! build the display list, raster the whole list, raster with the cached background, digest.
//! Run in release: `cargo test --release -p oa-scope-replay --test stage_timing -- --ignored
//! --nocapture`. Times are measurements only and decide nothing.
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
    replay_build, replay_new, replay_raster, replay_static_cache_bytes, replay_static_cache_stats,
};
use oa_scope_replay::rows::Callsigns;
use std::time::Instant;

const FRAMES: usize = 15;

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

fn us(ns: u128) -> String {
    format!("{:>9.1} us", ns as f64 / 1000.0)
}

#[test]
#[ignore = "timing harness; run in release"]
fn stage_times_by_traffic_level() {
    for (width, height, points, ring) in [
        (800u32, 600u32, 4000usize, 2000usize),
        (1024, 640, 4000, 2000),
    ] {
        let mut r = replay_new(
            busy_model(points, ring, 21),
            &config(width, height, 200.0, 10_000),
        )
        .unwrap();
        for aircraft in [0usize, 1_000, 10_000] {
            let store = traffic(aircraft, 2_000_000, 8);
            let (mut build, mut whole, mut cached, mut digest) = (vec![], vec![], vec![], vec![]);
            let mut reference = vec![0u8; r.buf.len()];
            for frame in 0..FRAMES + 2 {
                let t = Instant::now();
                replay_build(&mut r, &store, &Callsigns::default(), T0, "TIMING").unwrap();
                let b = t.elapsed().as_nanos();
                let t = Instant::now();
                rasterize(&r.list, &r.spec, &mut reference).unwrap();
                let w = t.elapsed().as_nanos();
                let t = Instant::now();
                replay_raster(&mut r).unwrap();
                let c = t.elapsed().as_nanos();
                let t = Instant::now();
                let d = frame_digest(&r.spec, &r.buf).unwrap();
                let g = t.elapsed().as_nanos();
                assert_eq!(r.buf, reference);
                assert_eq!(d, frame_digest(&r.spec, &reference).unwrap());
                if frame >= 2 {
                    build.push(b);
                    whole.push(w);
                    cached.push(c);
                    digest.push(g);
                }
            }
            let stats = replay_static_cache_stats(&r);
            let c = r.list.caps;
            println!(
                "  row order {} bytes",
                4 * (c.lines + c.rects + c.circles + c.polylines + c.texts)
            );
            println!(
            "{width}x{height}, {points} points, {aircraft} aircraft, list rows: lines {} rects {} circles {} polylines {} texts {}",
            r.list.lines.x0.len(),
            r.list.rects.x0.len(),
            r.list.circles.x.len(),
            r.list.polylines.start.len(),
            r.list.texts.x.len()
        );
            println!("  build display list      {}", us(median(build)));
            println!("  raster, whole list      {}", us(median(whole)));
            println!("  raster, cached static   {}", us(median(cached)));
            println!("  frame digest            {}", us(median(digest)));
            println!(
                "  background {} bytes; hits {} misses {} bypassed {}",
                replay_static_cache_bytes(&r),
                stats.hits,
                stats.misses,
                stats.bypassed
            );
        }
    }
}
