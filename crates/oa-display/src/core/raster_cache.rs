//! The static map background (**core**, B1): the layers below [`STATIC_LAYERS`] drawn once into a
//! cached buffer and copied under each frame, and the display list bucketed by layer so a frame
//! visits each primitive once, not once per layer. The pixels are exactly those of
//! [`crate::core::raster::rasterize`]: put-only drawing in ascending layer order gives the same
//! frame whether the lower layers were drawn a frame ago or now.
//!
//! Every table is allocated once ([`raster_scratch_new`], [`static_cache_new`]); a frame
//! allocates nothing. A background is reused only when two things agree with the frame that drew
//! it: the [`StaticKey`] (frame geometry, view, model identity) and a hash of every primitive in
//! the static layers. The key says when the inputs changed; the hash catches a list that was
//! changed in some other way, so a stale background is never copied under a different map.
//! Anything the cache cannot serve (a list larger than the scratch, a buffer of another size)
//! is drawn by the uncached path, with the same pixels.

use crate::core::list::{DisplayList, ListCaps, MAX_LAYERS, WIDTH_DASHED};
use crate::core::palette::bytes_of;
use crate::core::raster::{
    clamp, clear_frame, draw_circle, draw_dashed_polyline, draw_line_w, draw_text, fill_rect,
    frame_len, prepare, rasterize, Canvas, FrameSpec, RenderError,
};
use crate::core::scene::View;

/// Layers below this are the static map: rings, airways, boundaries and symbols (layers 0 to 5).
/// The text layer (6) and above carry map labels, which yield to traffic, and everything live.
pub const STATIC_LAYERS: u8 = 6;

/// Tables in draw order within a layer: rectangles, circles, polylines, lines, text.
const TABLES: usize = 5;
const LAYERS: usize = MAX_LAYERS;

/// The row order of a list, grouped by table and layer. A7.2: cold struct (one per display).
pub struct RasterScratch {
    /// Row numbers of each table, stable by layer, the tables one after the other.
    order: Vec<u32>,
    /// `start[t][k]..start[t][k + 1]` is the part of `order` holding table `t`'s layer `k`.
    start: [[u32; LAYERS + 1]; TABLES],
}

/// Everything the static layers depend on besides the display list. A7.2: cold struct.
#[derive(Clone, Debug, PartialEq)]
pub struct StaticKey {
    pub spec: FrameSpec,
    /// The projection (centre, range, size), the layer switches and the range thresholds.
    pub view: View,
    /// SHA-256 of the airspace model the map is built from.
    pub model: [u8; 32],
}

/// The background of the static layers. A7.2: cold struct (one per display).
pub struct StaticCache {
    bg: Vec<u8>,
    key: Option<StaticKey>,
    hash: u64,
    hits: u64,
    misses: u64,
    bypassed: u64,
}

/// How often the background was reused, redrawn, and not used at all. A7.2: cold struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaticCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub bypassed: u64,
}

/// The cached background's buffer, read only, for the scale tool's memory report.
pub fn static_cache_background(c: &StaticCache) -> &Vec<u8> {
    &c.bg
}

/// The cached background, when it is the one for `key` and a frame of `len` bytes: what a band
/// redraw copies its rows from.
pub(crate) fn background_rows<'a>(
    c: &'a StaticCache,
    key: &StaticKey,
    len: usize,
) -> Option<&'a [u8]> {
    (c.key.as_ref() == Some(key) && c.bg.len() == len).then_some(c.bg.as_slice())
}

/// The hash of the static content the cached background was drawn from.
pub(crate) fn background_hash(c: &StaticCache) -> u64 {
    c.hash
}

/// Counts a frame that took its static layers from the background without the whole-list hash.
pub(crate) fn note_background_reused(c: &mut StaticCache) {
    c.hits = c.hits.wrapping_add(1);
}

/// The row order's buffer, read only, for the scale tool's memory report.
pub fn raster_scratch_order(s: &RasterScratch) -> &Vec<u32> {
    &s.order
}

/// Allocates the row order for lists of at most `caps` rows.
pub fn raster_scratch_new(caps: &ListCaps) -> Result<RasterScratch, RenderError> {
    let rows = [
        caps.rects,
        caps.circles,
        caps.polylines,
        caps.lines,
        caps.texts,
    ]
    .iter()
    .try_fold(0usize, |sum, n| sum.checked_add(*n))
    .filter(|rows| u32::try_from(*rows).is_ok())
    .ok_or(RenderError::BadFrame("raster scratch rows exceed u32"))?;
    let mut order = Vec::new();
    order
        .try_reserve_exact(rows)
        .map_err(|_| RenderError::BadFrame("raster scratch could not be allocated"))?;
    order.resize(rows, 0);
    Ok(RasterScratch {
        order,
        start: [[0; LAYERS + 1]; TABLES],
    })
}

/// Allocates a background for frames of `spec`; its bytes are those of the frame.
pub fn static_cache_new(spec: &FrameSpec) -> Result<StaticCache, RenderError> {
    let bytes = frame_len(spec);
    let mut bg = Vec::new();
    bg.try_reserve_exact(bytes)
        .map_err(|_| RenderError::BadFrame("static background could not be allocated"))?;
    bg.resize(bytes, 0);
    Ok(StaticCache {
        bg,
        key: None,
        hash: 0,
        hits: 0,
        misses: 0,
        bypassed: 0,
    })
}

/// Bytes the background holds.
pub fn static_cache_bytes(c: &StaticCache) -> usize {
    c.bg.len()
}

/// The reuse counts since the cache was made.
pub fn static_cache_stats(c: &StaticCache) -> StaticCacheStats {
    StaticCacheStats {
        hits: c.hits,
        misses: c.misses,
        bypassed: c.bypassed,
    }
}

/// Groups the rows of every table by layer, keeping list order within a layer. False when the
/// list has more rows than the scratch was made for; nothing is grouped then.
fn bucket(l: &DisplayList, s: &mut RasterScratch) -> bool {
    let layers: [&[u8]; TABLES] = [
        &l.rects.layer,
        &l.circles.layer,
        &l.polylines.layer,
        &l.lines.layer,
        &l.texts.layer,
    ];
    let total = layers
        .iter()
        .fold(0usize, |sum, t| sum.saturating_add(t.len()));
    if total > s.order.len() {
        return false;
    }
    let mut base = 0u32;
    for (table, rows) in layers.iter().enumerate() {
        let mut count = [0u32; LAYERS];
        for &y in *rows {
            if let Some(n) = count.get_mut(usize::from(y)) {
                *n += 1;
            }
        }
        let mut cursor = [0u32; LAYERS];
        let Some(start) = s.start.get_mut(table) else {
            return false;
        };
        let mut at = base;
        for (k, n) in count.iter().enumerate() {
            if let (Some(slot), Some(c)) = (start.get_mut(k), cursor.get_mut(k)) {
                *slot = at;
                *c = at;
            }
            at += n;
        }
        if let Some(slot) = start.get_mut(LAYERS) {
            *slot = at;
        }
        base = at;
        for (i, &y) in rows.iter().enumerate() {
            let Some(c) = cursor.get_mut(usize::from(y)) else {
                continue;
            };
            if let (Some(slot), Ok(i)) = (s.order.get_mut(*c as usize), u32::try_from(i)) {
                *slot = i;
            }
            *c += 1;
        }
    }
    true
}

/// The row numbers of table `table` in layer `layer`, in list order.
fn rows_of(s: &RasterScratch, table: usize, layer: usize) -> &[u32] {
    let bounds = s
        .start
        .get(table)
        .and_then(|t| Some((*t.get(layer)?, *t.get(layer + 1)?)));
    bounds
        .and_then(|(from, to)| s.order.get(from as usize..to as usize))
        .unwrap_or(&[])
}

pub(crate) fn at<T: Copy>(v: &[T], i: u32) -> Option<T> {
    v.get(i as usize).copied()
}

/// Draws layers `from..to` from the grouped rows: the same primitives in the same order as the
/// per-layer scans of [`rasterize`].
fn draw_layers(c: &mut Canvas<'_>, l: &DisplayList, s: &RasterScratch, from: u8, to: u8) {
    for layer in from..to {
        if l.layers_used & (1 << layer) != 0 {
            draw_bucket(c, l, s, usize::from(layer));
        }
    }
}

fn draw_bucket(c: &mut Canvas<'_>, l: &DisplayList, s: &RasterScratch, layer: usize) {
    for &i in rows_of(s, 0, layer) {
        draw_rect_row(c, l, i);
    }
    for &i in rows_of(s, 1, layer) {
        draw_circle_row(c, l, i);
    }
    for &i in rows_of(s, 2, layer) {
        draw_polyline_row(c, l, i);
    }
    for &i in rows_of(s, 3, layer) {
        draw_line_row(c, l, i);
    }
    for &i in rows_of(s, 4, layer) {
        draw_text_row(c, l, i);
    }
}

fn colour_bytes(k: u8) -> [u8; 4] {
    bytes_of(k).unwrap_or([0; 4])
}

/// Draws row `i` of the rectangle table, as the layer scans of [`rasterize`] do.
pub(crate) fn draw_rect_row(c: &mut Canvas<'_>, l: &DisplayList, i: u32) {
    let r = &l.rects;
    if let (Some(x0), Some(y0), Some(x1), Some(y1), Some(k)) = (
        at(&r.x0, i),
        at(&r.y0, i),
        at(&r.x1, i),
        at(&r.y1, i),
        at(&r.colour, i),
    ) {
        fill_rect(
            c,
            colour_bytes(k),
            clamp(x0),
            clamp(y0),
            clamp(x1),
            clamp(y1),
        );
    }
}

/// Draws row `i` of the circle table.
pub(crate) fn draw_circle_row(c: &mut Canvas<'_>, l: &DisplayList, i: u32) {
    let ci = &l.circles;
    if let (Some(x), Some(y), Some(rad), Some(k)) =
        (at(&ci.x, i), at(&ci.y, i), at(&ci.r, i), at(&ci.colour, i))
    {
        draw_circle(
            c,
            colour_bytes(k),
            i64::from(x),
            i64::from(y),
            i64::from(rad),
        );
    }
}

/// Draws row `i` of the polyline table.
pub(crate) fn draw_polyline_row(c: &mut Canvas<'_>, l: &DisplayList, i: u32) {
    let p = &l.polylines;
    let (Some(st), Some(n), Some(k), Some(w)) = (
        at(&p.start, i),
        at(&p.len, i),
        at(&p.colour, i),
        at(&p.width, i),
    ) else {
        return;
    };
    let (st, n) = (st as usize, n as usize);
    let (Some(xs), Some(ys)) = (l.poly_x.get(st..st + n), l.poly_y.get(st..st + n)) else {
        return;
    };
    let b = colour_bytes(k);
    if w & WIDTH_DASHED != 0 {
        draw_dashed_polyline(c, b, xs, ys, w & !WIDTH_DASHED);
        return;
    }
    let mut prev: Option<(i64, i64)> = None;
    for (x, y) in xs.iter().zip(ys) {
        let cur = (i64::from(*x), i64::from(*y));
        draw_line_w(c, b, prev.unwrap_or(cur), cur, w);
        prev = Some(cur);
    }
}

/// Draws row `i` of the line table.
pub(crate) fn draw_line_row(c: &mut Canvas<'_>, l: &DisplayList, i: u32) {
    let ln = &l.lines;
    if let (Some(x0), Some(y0), Some(x1), Some(y1), Some(k), Some(w)) = (
        at(&ln.x0, i),
        at(&ln.y0, i),
        at(&ln.x1, i),
        at(&ln.y1, i),
        at(&ln.colour, i),
        at(&ln.width, i),
    ) {
        draw_line_w(
            c,
            colour_bytes(k),
            (i64::from(x0), i64::from(y0)),
            (i64::from(x1), i64::from(y1)),
            w,
        );
    }
}

/// Draws row `i` of the text table.
pub(crate) fn draw_text_row(c: &mut Canvas<'_>, l: &DisplayList, i: u32) {
    let t = &l.texts;
    let (Some(x), Some(y), Some(size), Some(align), Some(k)) = (
        at(&t.x, i),
        at(&t.y, i),
        at(&t.size, i),
        at(&t.align, i),
        at(&t.colour, i),
    ) else {
        return;
    };
    let (Some(st), Some(n)) = (at(&t.start, i), at(&t.len, i)) else {
        return;
    };
    let (st, n) = (st as usize, n as usize);
    if let Some(text) = l.text.get(st..st + n) {
        draw_text(
            c,
            colour_bytes(k),
            i64::from(x),
            i64::from(y),
            i64::from(size),
            align,
            text,
        );
    }
}

pub(crate) fn mix(h: u64, word: u64) -> u64 {
    (h.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95)
}

fn mix_i32(h: u64, v: i32) -> u64 {
    mix(h, u64::from(v as u32))
}

fn mix_bytes(h: u64, bytes: &[u8]) -> u64 {
    let mut h = mix(h, bytes.len() as u64);
    let words = bytes.chunks_exact(8);
    let tail = words.remainder();
    for w in words {
        let mut a = [0u8; 8];
        a.copy_from_slice(w);
        h = mix(h, u64::from_le_bytes(a));
    }
    tail.iter().fold(h, |h, b| mix(h, u64::from(*b)))
}

/// A hash of every primitive in the static layers: each field that reaches a pixel, the rows in
/// list order, and how many rows each table holds there.
fn static_hash(l: &DisplayList, s: &RasterScratch) -> u64 {
    let mut h = 0u64;
    for table in 0..TABLES {
        let rows = (0..usize::from(STATIC_LAYERS)).flat_map(|k| rows_of(s, table, k));
        h = mix(h, table as u64);
        for &i in rows {
            h = mix(h, u64::from(i));
            h = match table {
                0 => hash_rect(l, i, h),
                1 => hash_circle(l, i, h),
                2 => hash_polyline(l, i, h),
                3 => hash_line(l, i, h),
                _ => hash_text(l, i, h),
            };
        }
    }
    h
}

pub(crate) fn hash_rect(l: &DisplayList, i: u32, h: u64) -> u64 {
    let r = &l.rects;
    let h = [&r.x0, &r.y0, &r.x1, &r.y1]
        .iter()
        .fold(h, |h, v| mix_i32(h, at(v, i).unwrap_or(0)));
    mix(
        mix(h, u64::from(at(&r.colour, i).unwrap_or(0))),
        u64::from(at(&r.layer, i).unwrap_or(0)),
    )
}

pub(crate) fn hash_circle(l: &DisplayList, i: u32, h: u64) -> u64 {
    let c = &l.circles;
    let h = [&c.x, &c.y, &c.r]
        .iter()
        .fold(h, |h, v| mix_i32(h, at(v, i).unwrap_or(0)));
    mix(
        mix(h, u64::from(at(&c.colour, i).unwrap_or(0))),
        u64::from(at(&c.layer, i).unwrap_or(0)),
    )
}

pub(crate) fn hash_line(l: &DisplayList, i: u32, h: u64) -> u64 {
    let n = &l.lines;
    let h = [&n.x0, &n.y0, &n.x1, &n.y1]
        .iter()
        .fold(h, |h, v| mix_i32(h, at(v, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&n.colour, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&n.layer, i).unwrap_or(0)));
    mix(h, u64::from(at(&n.width, i).unwrap_or(0)))
}

pub(crate) fn hash_polyline(l: &DisplayList, i: u32, h: u64) -> u64 {
    let p = &l.polylines;
    let h = mix(h, u64::from(at(&p.colour, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&p.layer, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&p.width, i).unwrap_or(0)));
    let (st, n) = (
        at(&p.start, i).unwrap_or(0) as usize,
        at(&p.len, i).unwrap_or(0) as usize,
    );
    let h = mix(h, n as u64);
    match (l.poly_x.get(st..st + n), l.poly_y.get(st..st + n)) {
        (Some(xs), Some(ys)) => xs
            .iter()
            .zip(ys)
            .fold(h, |h, (x, y)| mix_i32(mix_i32(h, *x), *y)),
        _ => mix(h, u64::MAX),
    }
}

pub(crate) fn hash_text(l: &DisplayList, i: u32, h: u64) -> u64 {
    let t = &l.texts;
    let h = mix_i32(h, at(&t.x, i).unwrap_or(0));
    let h = mix_i32(h, at(&t.y, i).unwrap_or(0));
    let h = mix(h, u64::from(at(&t.size, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&t.align, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&t.colour, i).unwrap_or(0)));
    let h = mix(h, u64::from(at(&t.layer, i).unwrap_or(0)));
    let (st, n) = (
        at(&t.start, i).unwrap_or(0) as usize,
        at(&t.len, i).unwrap_or(0) as usize,
    );
    match l.text.get(st..st + n) {
        Some(text) => mix_bytes(h, text.as_bytes()),
        None => mix(h, u64::MAX),
    }
}

/// Copies the visible pixels of `from` over those of `to`; the row padding is left alone.
fn copy_visible(spec: &FrameSpec, from: &[u8], to: &mut [u8]) {
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    for (src, dst) in from
        .chunks_exact(stride)
        .zip(to.chunks_exact_mut(stride))
        .take(height)
    {
        if let (Some(src), Some(dst)) = (src.get(..width * 4), dst.get_mut(..width * 4)) {
            dst.copy_from_slice(src);
        }
    }
}

/// [`rasterize`] with the static layers served from the background when it is current: the same
/// checks first, the same errors with the buffer untouched, and the same pixels after.
pub fn rasterize_cached(
    l: &DisplayList,
    spec: &FrameSpec,
    buf: &mut [u8],
    scratch: &mut RasterScratch,
    cache: &mut StaticCache,
    key: &StaticKey,
) -> Result<(), RenderError> {
    prepare(l, spec, buf.len())?;
    if cache.bg.len() != frame_len(spec) || !bucket(l, scratch) {
        cache.bypassed = cache.bypassed.wrapping_add(1);
        return rasterize(l, spec, buf);
    }
    let hash = static_hash(l, scratch);
    if cache.key.as_ref() == Some(key) && cache.hash == hash {
        cache.hits = cache.hits.wrapping_add(1);
    } else {
        cache.misses = cache.misses.wrapping_add(1);
        cache.key = None;
        clear_frame(spec, &mut cache.bg, &crate::core::palette::PALETTE);
        let mut c = Canvas {
            buf: &mut cache.bg,
            w: i64::from(spec.width),
            h: i64::from(spec.height),
            stride: i64::from(spec.stride),
            lo: 0,
            hi: i64::from(spec.height),
        };
        draw_layers(&mut c, l, scratch, 0, STATIC_LAYERS);
        cache.key = Some(key.clone());
        cache.hash = hash;
    }
    copy_visible(spec, &cache.bg, buf);
    let mut c = Canvas {
        buf,
        w: i64::from(spec.width),
        h: i64::from(spec.height),
        stride: i64::from(spec.stride),
        lo: 0,
        hi: i64::from(spec.height),
    };
    draw_layers(&mut c, l, scratch, STATIC_LAYERS, MAX_LAYERS as u8);
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::core::list::{
        begin_polyline_dashed, begin_polyline_w, list_clear, list_new, push_circle, push_line_w,
        push_rect, push_text, push_vertex, ALIGN_CENTRE,
    };
    use crate::core::raster::frame_digest;
    use crate::core::scene::view_new;

    const PAD: u8 = 0xAB;
    const GUARD: usize = 24;

    fn caps() -> ListCaps {
        ListCaps {
            lines: 512,
            rects: 128,
            circles: 256,
            polylines: 128,
            poly_vertices: 1024,
            texts: 128,
            text_bytes: 4096,
        }
    }

    fn spec(w: u32, h: u32, extra_px: u32) -> FrameSpec {
        FrameSpec {
            width: w,
            height: h,
            stride: (w + extra_px) * 4,
        }
    }

    fn key(spec: FrameSpec) -> StaticKey {
        StaticKey {
            spec,
            view: view_new(
                419_786_000,
                -879_048_000,
                30.0,
                spec.width.max(64),
                spec.height.max(160),
            )
            .unwrap(),
            model: [7; 32],
        }
    }

    fn xorshift(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    fn below(s: &mut u64, n: u64) -> i32 {
        (xorshift(s) % n) as i32
    }

    /// `n` random primitives on layers `lo..hi`, coordinates in and a little beyond a frame of
    /// `w` by `h` pixels.
    fn scatter(l: &mut DisplayList, s: &mut u64, n: usize, lo: u8, hi: u8, w: u32, h: u32) {
        let words = ["", "A", "ORD 123", "FIX-ONE", "\u{2191}x"];
        let (xr, yr) = (u64::from(w) * 16 + 640, u64::from(h) * 16 + 640);
        for _ in 0..n {
            let layer = lo + (xorshift(s) % u64::from(hi - lo)) as u8;
            let colour = (xorshift(s) % 10) as u8;
            let pt = |s: &mut u64| (below(s, xr) - 320, below(s, yr) - 320);
            match xorshift(s) % 6 {
                0 => {
                    let (a, b) = (pt(s), pt(s));
                    push_line_w(l, a, b, colour, layer, 1 + (xorshift(s) % 2) as u8).unwrap();
                }
                1 => {
                    let (a, b) = (pt(s), pt(s));
                    push_rect(l, a, b, colour, layer).unwrap();
                }
                2 => {
                    let a = pt(s);
                    push_circle(l, a, below(s, 900), colour, layer).unwrap();
                }
                3 => {
                    if xorshift(s) % 2 == 0 {
                        begin_polyline_dashed(l, colour, layer, 1).unwrap();
                    } else {
                        begin_polyline_w(l, colour, layer, 2).unwrap();
                    }
                    for _ in 0..(1 + xorshift(s) % 5) {
                        let (x, y) = pt(s);
                        push_vertex(l, x, y).unwrap();
                    }
                }
                _ => {
                    let a = pt(s);
                    let word = words[(xorshift(s) % words.len() as u64) as usize];
                    let size = 6 + (xorshift(s) % 14) as u8;
                    push_text(l, a, size, (xorshift(s) % 3) as u8, colour, layer, word).unwrap();
                }
            }
        }
    }

    fn buffer(spec: &FrameSpec) -> Vec<u8> {
        vec![PAD; frame_len(spec) + GUARD]
    }

    /// The uncached raster and the cached raster of `l`: bytes equal everywhere (padding and the
    /// guard included) and the digests equal.
    fn assert_same(
        l: &DisplayList,
        spec: &FrameSpec,
        scratch: &mut RasterScratch,
        cache: &mut StaticCache,
        key: &StaticKey,
    ) {
        let mut old = buffer(spec);
        rasterize(l, spec, &mut old).unwrap();
        let mut new = buffer(spec);
        rasterize_cached(l, spec, &mut new, scratch, cache, key).unwrap();
        assert_eq!(old, new);
        assert_eq!(
            frame_digest(spec, &old).unwrap(),
            frame_digest(spec, &new).unwrap()
        );
    }

    // REQ: OA-DSP-113
    #[test]
    fn cached_frames_are_byte_identical_to_the_uncached_raster_over_200_frames() {
        let shapes = [(61, 47, 0), (96, 64, 5), (33, 90, 1), (128, 40, 0)];
        let mut s = 0x9E37_79B9_7F4A_7C15_u64;
        let mut frames = 0;
        for (w, h, extra) in shapes {
            let spec = spec(w, h, extra);
            let key = key(spec);
            let mut scratch = raster_scratch_new(&caps()).unwrap();
            let mut cache = static_cache_new(&spec).unwrap();
            let mut l = list_new(caps()).unwrap();
            // Traffic levels: none, a few, a full list.
            for (step, dynamic) in [0usize, 3, 40, 0, 12, 90, 1, 0]
                .iter()
                .cycle()
                .take(64)
                .enumerate()
            {
                // The map changes every eighth frame, and is sometimes empty.
                if step % 8 == 0 {
                    list_clear(&mut l);
                    let statics = if step % 16 == 0 { 0 } else { 60 };
                    scatter(&mut l, &mut s, statics, 0, STATIC_LAYERS, w, h);
                } else {
                    // Keep the map, drop the dynamic part: rebuild the list the same way.
                    let mut again = 0x1234_5678_9ABC_DEF1_u64 ^ (step as u64 / 8);
                    list_clear(&mut l);
                    let statics = if (step / 8) % 2 == 0 { 0 } else { 60 };
                    scatter(&mut l, &mut again, statics, 0, STATIC_LAYERS, w, h);
                }
                scatter(&mut l, &mut s, *dynamic, STATIC_LAYERS, 16, w, h);
                assert_same(&l, &spec, &mut scratch, &mut cache, &key);
                frames += 1;
            }
            let stats = static_cache_stats(&cache);
            assert!(stats.hits > 0 && stats.misses > 0);
            assert_eq!(stats.hits + stats.misses, 64);
            assert_eq!(stats.bypassed, 0);
        }
        assert_eq!(frames, 256);
    }

    // REQ: OA-DSP-113
    #[test]
    fn the_background_is_reused_while_the_static_layers_and_key_hold() {
        let spec = spec(80, 50, 2);
        let key = key(spec);
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut l = list_new(caps()).unwrap();
        let mut s = 99;
        let build = |l: &mut DisplayList, s: &mut u64, dynamic: usize| {
            list_clear(l);
            let mut fixed = 7;
            scatter(l, &mut fixed, 50, 0, STATIC_LAYERS, 80, 50);
            scatter(l, s, dynamic, STATIC_LAYERS, 16, 80, 50);
        };
        let seen = |c: &StaticCache| {
            let st = static_cache_stats(c);
            (st.hits, st.misses, st.bypassed)
        };
        build(&mut l, &mut s, 5);
        assert_same(&l, &spec, &mut scratch, &mut cache, &key);
        assert_eq!(seen(&cache), (0, 1, 0));
        for n in 1..=3 {
            build(&mut l, &mut s, 5 * n);
            assert_same(&l, &spec, &mut scratch, &mut cache, &key);
            assert_eq!(seen(&cache), (n as u64, 1, 0));
        }
    }

    fn primed(spec: FrameSpec) -> (DisplayList, RasterScratch, StaticCache, StaticKey) {
        let mut l = list_new(caps()).unwrap();
        let mut s = 5;
        scatter(
            &mut l,
            &mut s,
            40,
            0,
            STATIC_LAYERS,
            spec.width,
            spec.height,
        );
        scatter(
            &mut l,
            &mut s,
            10,
            STATIC_LAYERS,
            16,
            spec.width,
            spec.height,
        );
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let k = key(spec);
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).misses, 1);
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).hits, 1);
        (l, scratch, cache, k)
    }

    /// The key with one field changed must redraw the background, and the frame must still be
    /// the uncached frame.
    fn assert_key_change_misses(change: impl Fn(&mut StaticKey), what: &str) {
        let spec = spec(70, 60, 0);
        let (l, mut scratch, mut cache, mut k) = primed(spec);
        change(&mut k);
        assert_ne!(k, key(spec), "{what}: the change did not alter the key");
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        let st = static_cache_stats(&cache);
        assert_eq!((st.hits, st.misses), (1, 2), "{what} did not invalidate");
        // And the new key now hits.
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).hits, 2, "{what} did not settle");
    }

    // REQ: OA-DSP-113
    #[test]
    fn every_key_field_invalidates_the_background() {
        assert_key_change_misses(|k| k.spec.width += 1, "spec width");
        assert_key_change_misses(|k| k.spec.height += 1, "spec height");
        assert_key_change_misses(|k| k.spec.stride += 4, "spec stride");
        assert_key_change_misses(|k| k.model[31] ^= 1, "model hash");
        assert_key_change_misses(|k| k.model[0] ^= 0x80, "model hash first byte");
        assert_key_change_misses(|k| k.view.proj.centre_lat_e7 += 1, "centre latitude");
        assert_key_change_misses(|k| k.view.proj.centre_lon_e7 += 1, "centre longitude");
        assert_key_change_misses(|k| k.view.proj.range_nm += 1.0, "range");
        assert_key_change_misses(|k| k.view.proj.width += 1, "projection width");
        assert_key_change_misses(|k| k.view.proj.height += 1, "projection height");
        assert_key_change_misses(|k| k.view.proj.top_inset += 1, "top inset");
        assert_key_change_misses(|k| k.view.proj.cx16 += 1.0, "projected centre x");
        assert_key_change_misses(|k| k.view.proj.scale *= 2.0, "scale");
        assert_key_change_misses(
            |k| {
                if let Some(b) = k.view.bbox.as_mut() {
                    b.lat_min -= 1;
                }
            },
            "bounding box",
        );
        type Flip = fn(&mut StaticKey);
        let flips: [(&str, Flip); 9] = [
            ("own-boundary", |k| k.view.layers.own_boundary ^= true),
            ("neighbour-boundaries", |k| {
                k.view.layers.neighbour_boundaries ^= true;
            }),
            ("high-airways", |k| k.view.layers.high_airways ^= true),
            ("low-airways", |k| k.view.layers.low_airways ^= true),
            ("vors", |k| k.view.layers.vors ^= true),
            ("airports", |k| k.view.layers.airports ^= true),
            ("fixes", |k| k.view.layers.fixes ^= true),
            ("labels", |k| k.view.layers.labels ^= true),
            ("rings", |k| k.view.layers.rings ^= true),
        ];
        for (name, flip) in flips {
            assert_key_change_misses(flip, name);
        }
        type Bump = fn(&mut StaticKey);
        let bumps: [(&str, Bump); 7] = [
            ("fix threshold", |k| k.view.fix_max_nm += 1.0),
            ("terminal waypoint threshold", |k| {
                k.view.terminal_wpt_max_nm += 1.0
            }),
            ("runway threshold", |k| k.view.runway_max_nm += 1.0),
            ("non-IFR airport threshold", |k| {
                k.view.non_ifr_airport_max_nm += 1.0
            }),
            ("minor navaid threshold", |k| {
                k.view.minor_navaid_max_nm += 1.0
            }),
            ("label threshold", |k| k.view.label_max_nm += 1.0),
            ("major label threshold", |k| {
                k.view.major_label_max_nm += 1.0
            }),
        ];
        for (name, bump) in bumps {
            assert_key_change_misses(bump, name);
        }
    }

    // REQ: OA-DSP-113
    #[test]
    fn a_key_with_a_nan_never_matches_and_always_redraws() {
        let spec = spec(70, 60, 0);
        let (l, mut scratch, mut cache, mut k) = primed(spec);
        k.view.fix_max_nm = f64::NAN;
        for n in 1..=2 {
            assert_same(&l, &spec, &mut scratch, &mut cache, &k);
            assert_eq!(static_cache_stats(&cache).misses, 1 + n);
        }
    }

    type Edit = Box<dyn Fn(&mut DisplayList)>;

    /// Changes the static layers of the primed list in one way and says what changed.
    fn static_edits() -> Vec<(&'static str, Edit)> {
        let mut e: Vec<(&'static str, Edit)> = Vec::new();
        e.push((
            "line pushed",
            Box::new(|l| push_line_w(l, (0, 0), (900, 900), 3, 2, 1).unwrap()),
        ));
        e.push((
            "rect pushed",
            Box::new(|l| push_rect(l, (0, 0), (90, 90), 3, 0).unwrap()),
        ));
        e.push((
            "circle pushed",
            Box::new(|l| push_circle(l, (80, 80), 70, 3, 5).unwrap()),
        ));
        e.push((
            "polyline pushed",
            Box::new(|l| {
                begin_polyline_w(l, 3, 4, 1).unwrap();
                push_vertex(l, 5, 5).unwrap();
                push_vertex(l, 500, 90).unwrap();
            }),
        ));
        e.push((
            "text pushed",
            Box::new(|l| push_text(l, (40, 40), 9, 0, 3, 3, "NEW").unwrap()),
        ));
        e.push(("line x0", Box::new(|l| l.lines.x0[0] += 1)));
        e.push(("line y0", Box::new(|l| l.lines.y0[0] += 1)));
        e.push(("line x1", Box::new(|l| l.lines.x1[0] += 1)));
        e.push(("line y1", Box::new(|l| l.lines.y1[0] += 1)));
        e.push(("line colour", Box::new(|l| l.lines.colour[0] ^= 1)));
        e.push(("line width", Box::new(|l| l.lines.width[0] ^= 3)));
        e.push((
            "line layer",
            Box::new(|l| l.lines.layer[0] = (l.lines.layer[0] + 1) % STATIC_LAYERS),
        ));
        e.push(("rect x0", Box::new(|l| l.rects.x0[0] += 1)));
        e.push(("rect y0", Box::new(|l| l.rects.y0[0] += 1)));
        e.push(("rect x1", Box::new(|l| l.rects.x1[0] += 1)));
        e.push(("rect y1", Box::new(|l| l.rects.y1[0] += 1)));
        e.push(("rect colour", Box::new(|l| l.rects.colour[0] ^= 1)));
        e.push(("circle x", Box::new(|l| l.circles.x[0] += 1)));
        e.push(("circle y", Box::new(|l| l.circles.y[0] += 1)));
        e.push(("circle r", Box::new(|l| l.circles.r[0] += 1)));
        e.push(("circle colour", Box::new(|l| l.circles.colour[0] ^= 1)));
        e.push(("polyline colour", Box::new(|l| l.polylines.colour[0] ^= 1)));
        e.push(("polyline width", Box::new(|l| l.polylines.width[0] ^= 0x80)));
        e.push(("polyline vertex x", Box::new(|l| l.poly_x[0] += 1)));
        e.push(("polyline vertex y", Box::new(|l| l.poly_y[0] += 1)));
        e.push(("text x", Box::new(|l| l.texts.x[0] += 1)));
        e.push(("text y", Box::new(|l| l.texts.y[0] += 1)));
        e.push(("text size", Box::new(|l| l.texts.size[0] += 1)));
        e.push((
            "text align",
            Box::new(|l| l.texts.align[0] = (l.texts.align[0] + 1) % 3),
        ));
        e.push(("text colour", Box::new(|l| l.texts.colour[0] ^= 1)));
        e.push((
            "text bytes",
            Box::new(|l| {
                let at = l.texts.start[0] as usize;
                let mut bytes = l.text.clone().into_bytes();
                bytes[at] = if bytes[at] == b'Z' { b'Y' } else { b'Z' };
                l.text = String::from_utf8(bytes).unwrap();
            }),
        ));
        e
    }

    /// A list with at least one primitive of every kind in the static layers, so each edit above
    /// has something to change.
    fn full_static_list(spec: &FrameSpec) -> DisplayList {
        let mut l = list_new(caps()).unwrap();
        push_line_w(&mut l, (10, 20), (700, 500), 1, 1, 2).unwrap();
        push_rect(&mut l, (30, 30), (400, 300), 2, 0).unwrap();
        push_circle(&mut l, (200, 200), 160, 4, 2).unwrap();
        begin_polyline_dashed(&mut l, 5, 3, 1).unwrap();
        push_vertex(&mut l, 0, 0).unwrap();
        push_vertex(&mut l, 800, 300).unwrap();
        push_text(
            &mut l,
            (100, 100),
            10,
            ALIGN_CENTRE,
            6,
            4,
            "ABC-12 LONGER TEXT 17",
        )
        .unwrap();
        let mut s = 3;
        scatter(
            &mut l,
            &mut s,
            6,
            STATIC_LAYERS,
            16,
            spec.width,
            spec.height,
        );
        l
    }

    // REQ: OA-DSP-113
    #[test]
    fn every_change_to_a_static_primitive_redraws_and_no_change_above_them_does() {
        let spec = spec(64, 48, 0);
        for (what, edit) in static_edits() {
            let mut l = full_static_list(&spec);
            let mut scratch = raster_scratch_new(&caps()).unwrap();
            let mut cache = static_cache_new(&spec).unwrap();
            let k = key(spec);
            assert_same(&l, &spec, &mut scratch, &mut cache, &k);
            edit(&mut l);
            assert_same(&l, &spec, &mut scratch, &mut cache, &k);
            let st = static_cache_stats(&cache);
            assert_eq!((st.hits, st.misses), (0, 2), "{what} did not invalidate");
        }
        // The same key and static layers with another dynamic layer: a hit, the same pixels.
        let mut l = full_static_list(&spec);
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let k = key(spec);
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        push_text(&mut l, (50, 300), 12, 0, 7, STATIC_LAYERS, "TRAFFIC").unwrap();
        push_line_w(&mut l, (0, 0), (500, 500), 8, 15, 1).unwrap();
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        let st = static_cache_stats(&cache);
        assert_eq!((st.hits, st.misses), (1, 1));
    }

    // REQ: OA-DSP-113
    #[test]
    fn only_the_layers_the_list_says_it_uses_are_drawn_whole_or_cached() {
        let spec = spec(64, 48, 0);
        let k = key(spec);
        for layer in [2u8, 8] {
            let mut l = list_new(caps()).unwrap();
            push_line_w(&mut l, (0, 400), (1000, 400), 3, layer, 1).unwrap();
            let mut scratch = raster_scratch_new(&caps()).unwrap();
            let mut cache = static_cache_new(&spec).unwrap();
            // The list says the layer is in use: the line is drawn, by both paths.
            let mut drawn = buffer(&spec);
            rasterize(&l, &spec, &mut drawn).unwrap();
            assert_same(&l, &spec, &mut scratch, &mut cache, &k);
            // The list says the layer is empty: nothing of it is drawn, by either path.
            l.layers_used &= !(1 << layer);
            let mut blank = buffer(&spec);
            rasterize(&l, &spec, &mut blank).unwrap();
            assert_ne!(drawn, blank);
            let mut cache = static_cache_new(&spec).unwrap();
            assert_same(&l, &spec, &mut scratch, &mut cache, &k);
            let mut got = buffer(&spec);
            rasterize_cached(&l, &spec, &mut got, &mut scratch, &mut cache, &k).unwrap();
            assert_eq!(got, blank);
        }
    }

    // REQ: OA-DSP-113
    #[test]
    fn the_static_layers_end_below_the_text_layer() {
        let spec = spec(64, 48, 0);
        let mut l = list_new(caps()).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let k = key(spec);
        push_line_w(&mut l, (0, 100), (1000, 100), 3, STATIC_LAYERS - 1, 1).unwrap();
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        // Layer 5 is static: editing it redraws. Layer 6 is not: editing it hits.
        l.lines.x1[0] += 16;
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).misses, 2);
        let mut m = list_new(caps()).unwrap();
        push_line_w(&mut m, (0, 100), (1000, 100), 3, STATIC_LAYERS, 1).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        assert_same(&m, &spec, &mut scratch, &mut cache, &k);
        m.lines.x1[0] += 16;
        assert_same(&m, &spec, &mut scratch, &mut cache, &k);
        let st = static_cache_stats(&cache);
        assert_eq!((st.hits, st.misses), (1, 1));
        assert_eq!(STATIC_LAYERS, 6);
    }

    // REQ: OA-DSP-113
    #[test]
    fn a_list_the_scratch_or_cache_cannot_serve_is_drawn_uncached_with_the_same_pixels() {
        let spec = spec(64, 48, 0);
        let l = full_static_list(&spec);
        let k = key(spec);
        // A scratch made for a smaller list.
        let mut small = raster_scratch_new(&ListCaps {
            lines: 1,
            rects: 1,
            circles: 1,
            polylines: 1,
            poly_vertices: 0,
            texts: 1,
            text_bytes: 0,
        })
        .unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        assert_same(&l, &spec, &mut small, &mut cache, &k);
        let st = static_cache_stats(&cache);
        assert_eq!((st.hits, st.misses, st.bypassed), (0, 0, 1));
        // A background made for another frame size.
        let other = super::super::raster::FrameSpec {
            width: 65,
            stride: 65 * 4,
            ..spec
        };
        let mut wrong = static_cache_new(&other).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        assert_same(&l, &spec, &mut scratch, &mut wrong, &k);
        assert_eq!(static_cache_stats(&wrong).bypassed, 1);
        // Exactly large enough serves.
        let mut exact = raster_scratch_new(&ListCaps {
            lines: l.lines.x0.len(),
            rects: l.rects.x0.len(),
            circles: l.circles.x.len(),
            polylines: l.polylines.start.len(),
            poly_vertices: 0,
            texts: l.texts.x.len(),
            text_bytes: 0,
        })
        .unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        assert_same(&l, &spec, &mut exact, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).misses, 1);
        // One row short of that does not.
        let mut short = raster_scratch_new(&ListCaps {
            lines: l.lines.x0.len() - 1,
            rects: l.rects.x0.len(),
            circles: l.circles.x.len(),
            polylines: l.polylines.start.len(),
            poly_vertices: 0,
            texts: l.texts.x.len(),
            text_bytes: 0,
        })
        .unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        assert_same(&l, &spec, &mut short, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).bypassed, 1);
    }

    // REQ: OA-DSP-113
    #[test]
    fn a_refused_list_leaves_the_buffer_and_the_background_alone() {
        let spec = spec(64, 48, 0);
        let (mut l, mut scratch, mut cache, k) = primed(spec);
        let before = static_cache_stats(&cache);
        l.faulted = true;
        let mut buf = buffer(&spec);
        let err = rasterize_cached(&l, &spec, &mut buf, &mut scratch, &mut cache, &k);
        assert_eq!(err, Err(RenderError::FaultedList));
        assert!(buf.iter().all(|&b| b == PAD));
        assert_eq!(static_cache_stats(&cache), before);
        // A buffer too short for the frame is the same refusal as the uncached path gives.
        l.faulted = false;
        let mut short = vec![0u8; frame_len(&spec) - 1];
        let want = rasterize(&l, &spec, &mut short.clone());
        let got = rasterize_cached(&l, &spec, &mut short, &mut scratch, &mut cache, &k);
        assert!(want.is_err());
        assert_eq!(got, want);
        // The background survived: the next good frame still hits.
        assert_same(&l, &spec, &mut scratch, &mut cache, &k);
        assert_eq!(static_cache_stats(&cache).hits, before.hits + 1);
    }

    // REQ: OA-DSP-113
    #[test]
    fn rows_are_grouped_by_table_and_layer_in_list_order() {
        let mut l = list_new(caps()).unwrap();
        for (i, layer) in [3u8, 0, 3, 15, 0, 3].iter().enumerate() {
            push_line_w(&mut l, (i as i32, 0), (i as i32, 9), 1, *layer, 1).unwrap();
        }
        push_rect(&mut l, (0, 0), (1, 1), 1, 7).unwrap();
        push_rect(&mut l, (0, 0), (1, 1), 1, 2).unwrap();
        let mut s = raster_scratch_new(&caps()).unwrap();
        assert!(bucket(&l, &mut s));
        assert_eq!(rows_of(&s, 3, 0), &[1, 4]);
        assert_eq!(rows_of(&s, 3, 3), &[0, 2, 5]);
        assert_eq!(rows_of(&s, 3, 15), &[3]);
        assert!(rows_of(&s, 3, 1).is_empty());
        assert_eq!(rows_of(&s, 0, 2), &[1]);
        assert_eq!(rows_of(&s, 0, 7), &[0]);
        assert!(rows_of(&s, 0, 3).is_empty());
        assert!(rows_of(&s, 1, 0).is_empty() && rows_of(&s, 4, 15).is_empty());
        // Out-of-range asks are empty, not a panic.
        assert!(rows_of(&s, 9, 0).is_empty() && rows_of(&s, 0, 99).is_empty());
        assert_eq!(s.start[3][LAYERS] - s.start[3][0], 6);
        assert_eq!(s.start[0][LAYERS] - s.start[0][0], 2);
    }

    // REQ: OA-DSP-113
    #[test]
    fn the_hash_is_pinned_and_tells_apart_what_a_frame_can_show() {
        assert_eq!(mix(1, 2), 15173113486080567242);
        assert_eq!(mix_i32(1, -1), 11965239545946743499);
        assert_eq!(mix_bytes(1, b""), 3429551472952562336);
        assert_eq!(mix_bytes(1, b"ABCDEFGH"), 8263476749166449934);
        assert_eq!(mix_bytes(1, b"ABCDEFGHI"), 13340810766426128574);
        assert_ne!(mix_bytes(1, &[1]), mix_bytes(1, &[1, 0]));
        assert_ne!(
            mix_bytes(1, &[0; 8]),
            mix_bytes(1, &[0, 0, 0, 0, 0, 0, 0, 1])
        );
        assert_ne!(mix_bytes(1, b"ABCDEFGHI"), mix_bytes(1, b"ABCDEFGHJ"));
        assert_ne!(mix_bytes(1, b"ABCDEFGHI"), mix_bytes(1, b"BBCDEFGHI"));
        let spec = spec(64, 48, 0);
        let l = full_static_list(&spec);
        let mut s = raster_scratch_new(&caps()).unwrap();
        assert!(bucket(&l, &mut s));
        assert_eq!(static_hash(&l, &s), 18224990800859489777);
    }

    // REQ: OA-DSP-113
    #[test]
    fn the_scratch_is_sized_from_the_caps_and_refuses_what_cannot_be_counted() {
        let s = raster_scratch_new(&caps()).unwrap();
        assert_eq!(s.order.len(), 128 + 256 + 128 + 512 + 128);
        assert!(std::ptr::eq(raster_scratch_order(&s), &s.order));
        let huge = ListCaps {
            lines: usize::MAX,
            ..caps()
        };
        assert!(raster_scratch_new(&huge).is_err());
        let over_u32 = ListCaps {
            lines: u32::MAX as usize,
            ..caps()
        };
        assert!(raster_scratch_new(&over_u32).is_err());
        let spec = spec(31, 17, 3);
        let c = static_cache_new(&spec).unwrap();
        assert_eq!(static_cache_bytes(&c), 31 * 4 * 17 + 3 * 4 * 17);
        assert_eq!(static_cache_stats(&c), StaticCacheStats::default());
        assert!(std::ptr::eq(static_cache_background(&c), &c.bg));
    }

    fn one_of_each() -> DisplayList {
        let mut l = list_new(caps()).unwrap();
        push_rect(&mut l, (32, 32), (192, 192), 1, 0).unwrap();
        push_circle(&mut l, (128, 128), 48, 1, 0).unwrap();
        begin_polyline_w(&mut l, 1, 0, 2).unwrap();
        push_vertex(&mut l, 16, 16).unwrap();
        push_vertex(&mut l, 200, 200).unwrap();
        push_line_w(&mut l, (16, 200), (200, 16), 1, 0, 1).unwrap();
        push_text(&mut l, (32, 128), 11, ALIGN_CENTRE, 1, 0, "A").unwrap();
        l
    }

    fn draw_all(l: &DisplayList, row: u32) -> Vec<u8> {
        let mut buf = vec![PAD; 16 * 16 * 4];
        let mut c = Canvas {
            buf: &mut buf,
            w: 16,
            h: 16,
            stride: 64,
            lo: 0,
            hi: 16,
        };
        draw_rect_row(&mut c, l, row);
        draw_circle_row(&mut c, l, row);
        draw_polyline_row(&mut c, l, row);
        draw_line_row(&mut c, l, row);
        draw_text_row(&mut c, l, row);
        buf
    }

    // Derivation: a row the table does not hold, a polyline or text whose span lies past its
    // vertex or byte table, and a colour outside the palette (drawn as zero bytes) draw nothing
    // wrong and write nothing outside the pixels of the primitive.
    // REQ: OA-DSP-053
    #[test]
    fn a_row_a_span_or_a_colour_the_tables_do_not_hold_is_dropped_or_drawn_as_zero_bytes() {
        let l = one_of_each();
        assert_ne!(draw_all(&l, 0), vec![PAD; 16 * 16 * 4]);
        assert_eq!(draw_all(&l, 1), vec![PAD; 16 * 16 * 4]);
        assert_eq!(draw_all(&l, u32::MAX), vec![PAD; 16 * 16 * 4]);
        let mut bad_poly = one_of_each();
        bad_poly.polylines.len[0] = 1000;
        let mut c_poly = one_of_each();
        c_poly.rects.colour.clear();
        c_poly.circles.colour.clear();
        c_poly.lines.colour.clear();
        c_poly.texts.colour.clear();
        let mut buf = vec![PAD; 16 * 16 * 4];
        let mut c = Canvas {
            buf: &mut buf,
            w: 16,
            h: 16,
            stride: 64,
            lo: 0,
            hi: 16,
        };
        draw_polyline_row(&mut c, &bad_poly, 0);
        assert_eq!(buf, vec![PAD; 16 * 16 * 4]);
        let mut bad_text = one_of_each();
        bad_text.texts.len[0] = 1000;
        let mut c = Canvas {
            buf: &mut buf,
            w: 16,
            h: 16,
            stride: 64,
            lo: 0,
            hi: 16,
        };
        draw_text_row(&mut c, &bad_text, 0);
        assert_eq!(buf, vec![PAD; 16 * 16 * 4]);
        // A text row whose start column is short is dropped.
        let mut short_start = one_of_each();
        short_start.texts.start.clear();
        let mut c = Canvas {
            buf: &mut buf,
            w: 16,
            h: 16,
            stride: 64,
            lo: 0,
            hi: 16,
        };
        draw_text_row(&mut c, &short_start, 0);
        assert_eq!(buf, vec![PAD; 16 * 16 * 4]);
        // Rows whose colour column is short are dropped.
        let mut c = Canvas {
            buf: &mut buf,
            w: 16,
            h: 16,
            stride: 64,
            lo: 0,
            hi: 16,
        };
        draw_rect_row(&mut c, &c_poly, 0);
        draw_circle_row(&mut c, &c_poly, 0);
        draw_line_row(&mut c, &c_poly, 0);
        draw_text_row(&mut c, &c_poly, 0);
        assert_eq!(buf, vec![PAD; 16 * 16 * 4]);
        // A colour past the palette is zero bytes, in the pixels of the rectangle.
        let mut off = one_of_each();
        off.rects.colour[0] = 250;
        let mut buf = vec![PAD; 16 * 16 * 4];
        let mut c = Canvas {
            buf: &mut buf,
            w: 16,
            h: 16,
            stride: 64,
            lo: 0,
            hi: 16,
        };
        draw_rect_row(&mut c, &off, 0);
        assert_eq!(&buf[(5 * 16 + 5) * 4..(5 * 16 + 5) * 4 + 4], [0, 0, 0, 0]);
        assert_eq!(&buf[..4], [PAD; 4]);
        assert_eq!(colour_bytes(250), [0; 4]);
    }
}
