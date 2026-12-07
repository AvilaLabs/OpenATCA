//! The redraw of only the rows that changed, and the digest from the last rows that did
//! (**core**, B1). A controls redraw changes a console row, a tool mark or an entry text, so most
//! of its frame is the frame before it; drawing the whole list and hashing the whole frame again
//! costs the same as the first time.
//!
//! [`Incremental`] keeps, for every primitive of the list as last drawn, a hash of the fields that
//! reach a pixel, its layer and the pixel rows it can touch. A redraw compares the list in hand with
//! that, finds the primitives that differ (in either version), and takes the pixel rows they could
//! touch, old and new, as the band to draw again. The band is the cached background of the static
//! layers, then every primitive of the other layers that can touch the band, in the order the
//! whole draw uses, clipped to the band. Drawing is put-only (a pixel holds the last primitive
//! that wrote it), so the pixels of the band are those of the whole draw and the pixels outside it
//! are those the whole draw gave before, which no changed primitive reaches. When a static layer
//! changed or the state is not that of the buffer, the whole list is drawn as before.
//!
//! The digest keeps the hasher's state at every [`MARK_ROWS`] rows of the frame it last hashed; a
//! digest after a band starts from the state at the last mark above the band and hashes the rest.
//! SHA-256 over the same bytes gives the same digest from any chunking, so the digest is that of
//! hashing the whole frame.
//!
//! Every table is allocated once ([`incremental_new`]); a redraw allocates nothing.

use crate::core::list::{DisplayList, ListCaps, MAX_LAYERS};
use crate::core::profile::Brightness;
use crate::core::raster::{check_frame, clamp, frame_len, prepare, Canvas, FrameSpec, RenderError};
use crate::core::raster_cache::{
    at, background_rows, draw_circle_row, draw_line_row, draw_polyline_row, draw_rect_row,
    draw_text_row, hash_circle, hash_line, hash_polyline, hash_rect, hash_text,
    note_background_reused, rasterize_cached, RasterScratch, StaticCache, StaticKey, STATIC_LAYERS,
};
use oa_sha256::core::sha256::{Digest, Sha256};

/// Tables in the order the whole draw visits them within a layer.
const TABLES: usize = 5;
const RECTS: usize = 0;
const CIRCLES: usize = 1;
const POLYLINES: usize = 2;
const LINES: usize = 3;

/// Frame rows between two saved states of the digest.
pub const MARK_ROWS: usize = 16;

/// Rows the span of a primitive is held in: `y0 | y1 << 16`, `y0 > y1` for none.
const NO_ROWS: u32 = 1;

/// What a redraw drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// The whole list.
    Whole,
    /// Only the pixel rows `lo..=hi`; the rest of the frame is as it was.
    Rows { lo: u32, hi: u32 },
}

/// The list as last drawn, and the digest's saved states. A7.2: cold struct (one per display).
pub struct Incremental {
    hash: [Vec<u64>; TABLES],
    span: [Vec<u32>; TABLES],
    layer: [Vec<u8>; TABLES],
    /// Rows of each table the last draw held.
    len: [usize; TABLES],
    hits: [Vec<u32>; TABLES],
    /// Whether the rows above are those of the buffer's pixels, for `spec` and `brightness`.
    valid: bool,
    spec: FrameSpec,
    brightness: Option<Brightness>,
    /// The hasher's state before row `MARK_ROWS * k` of the frame last hashed, for each `k`.
    marks: Vec<Sha256>,
    /// How many states `marks` has room for (made once; a push never passes it).
    marks_rows: usize,
    marks_valid: bool,
    /// The first pixel row changed since the digest was last taken.
    dirty_from: usize,
    /// Redraws that drew a band, and those that drew the whole list, since the state was made.
    bands: u64,
    wholes: u64,
}

/// How many redraws drew a band and how many drew the whole list.
pub fn incremental_counts(inc: &Incremental) -> (u64, u64) {
    (inc.bands, inc.wholes)
}

/// Allocates the state for lists of at most `caps` rows and frames of `spec`.
pub fn incremental_new(caps: &ListCaps, spec: &FrameSpec) -> Result<Incremental, RenderError> {
    fn table<T: Clone + Default>(n: usize) -> Result<Vec<T>, RenderError> {
        let mut v = Vec::new();
        v.try_reserve_exact(n)
            .map_err(|_| RenderError::BadFrame("incremental state could not be allocated"))?;
        v.resize(n, T::default());
        Ok(v)
    }
    let rows = [
        caps.rects,
        caps.circles,
        caps.polylines,
        caps.lines,
        caps.texts,
    ];
    let mut hash: [Vec<u64>; TABLES] = Default::default();
    let mut span: [Vec<u32>; TABLES] = Default::default();
    let mut layer: [Vec<u8>; TABLES] = Default::default();
    let mut hits: [Vec<u32>; TABLES] = Default::default();
    for (t, n) in rows.iter().enumerate() {
        let n =
            u32::try_from(*n).map_err(|_| RenderError::BadFrame("incremental rows exceed u32"))?;
        if let (Some(h), Some(s), Some(l), Some(x)) = (
            hash.get_mut(t),
            span.get_mut(t),
            layer.get_mut(t),
            hits.get_mut(t),
        ) {
            *h = table(n as usize)?;
            *s = table(n as usize)?;
            *l = table(n as usize)?;
            x.try_reserve_exact(n as usize)
                .map_err(|_| RenderError::BadFrame("incremental state could not be allocated"))?;
        }
    }
    let marks_rows = spec.height as usize / MARK_ROWS + 2;
    let mut marks = Vec::new();
    marks
        .try_reserve_exact(marks_rows)
        .map_err(|_| RenderError::BadFrame("incremental state could not be allocated"))?;
    Ok(Incremental {
        hash,
        span,
        layer,
        len: [0; TABLES],
        hits,
        valid: false,
        spec: *spec,
        brightness: None,
        marks,
        marks_rows,
        marks_valid: false,
        dirty_from: 0,
        bands: 0,
        wholes: 0,
    })
}

/// Forgets the list: the buffer was written some other way, so the next redraw draws it whole.
pub fn incremental_invalidate(inc: &mut Incremental) {
    inc.valid = false;
    inc.marks_valid = false;
}

fn table_len(l: &DisplayList, t: usize) -> usize {
    match t {
        RECTS => l.rects.x0.len(),
        CIRCLES => l.circles.x.len(),
        POLYLINES => l.polylines.start.len(),
        LINES => l.lines.x0.len(),
        _ => l.texts.x.len(),
    }
}

/// The pixel rows `(lo, hi)`, inclusive and before clipping to the frame, that row `i` of table `t`
/// can write, with a margin over the exact figure. The margins are those the property tests hold
/// the figure to; a drawn primitive is never outside them.
fn rows_of_primitive(l: &DisplayList, t: usize, i: u32) -> Option<(i64, i64)> {
    let px = |v: i64| v >> 4;
    match t {
        RECTS => {
            let (y0, y1) = (clamp(at(&l.rects.y0, i)?), clamp(at(&l.rects.y1, i)?));
            Some((px(y0.min(y1)) - 1, px(y0.max(y1)) + 1))
        }
        CIRCLES => {
            let cy = px(clamp(at(&l.circles.y, i)?));
            let r = (i64::from(at(&l.circles.r, i)?).clamp(0, 1 << 30) + 8) >> 4;
            Some((cy - r - 1, cy + r + 1))
        }
        POLYLINES => {
            let (st, n) = (
                at(&l.polylines.start, i)? as usize,
                at(&l.polylines.len, i)? as usize,
            );
            let ys = l.poly_y.get(st..st.checked_add(n)?)?;
            let lo = ys.iter().map(|y| px(clamp(*y))).min()?;
            let hi = ys.iter().map(|y| px(clamp(*y))).max()?;
            Some((lo - 3, hi + 3))
        }
        LINES => {
            let (y0, y1) = (clamp(at(&l.lines.y0, i)?), clamp(at(&l.lines.y1, i)?));
            Some((px(y0.min(y1)) - 2, px(y0.max(y1)) + 2))
        }
        _ => {
            let top = clamp(at(&l.texts.y, i)?);
            let size = i64::from(at(&l.texts.size, i)?);
            let depth = i64::from(crate::core::font::MAX_Y) * size * 16
                / i64::from(crate::core::font::CAP_HEIGHT);
            Some((px(top) - 2, px(top + depth) + 2))
        }
    }
}

fn row_hash(l: &DisplayList, t: usize, i: u32) -> u64 {
    let seed = (t as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    match t {
        RECTS => hash_rect(l, i, seed),
        CIRCLES => hash_circle(l, i, seed),
        POLYLINES => hash_polyline(l, i, seed),
        LINES => hash_line(l, i, seed),
        _ => hash_text(l, i, seed),
    }
}

fn layer_column(l: &DisplayList, t: usize) -> &[u8] {
    match t {
        RECTS => &l.rects.layer,
        CIRCLES => &l.circles.layer,
        POLYLINES => &l.polylines.layer,
        LINES => &l.lines.layer,
        _ => &l.texts.layer,
    }
}

/// `y0 | y1 << 16` of the rows in `rows` inside a frame `height` rows tall; [`NO_ROWS`] for none.
fn pack_span(rows: Option<(i64, i64)>, height: i64) -> u32 {
    let Some((lo, hi)) = rows else {
        return NO_ROWS;
    };
    let (lo, hi) = (lo.max(0), hi.min(height - 1));
    match (u16::try_from(lo), u16::try_from(hi)) {
        (Ok(a), Ok(b)) if lo <= hi => u32::from(a) | u32::from(b) << 16,
        _ => NO_ROWS,
    }
}

fn unpack_span(span: u32) -> Option<(usize, usize)> {
    let (lo, hi) = ((span & 0xFFFF) as usize, (span >> 16) as usize);
    (lo <= hi).then_some((lo, hi))
}

/// What the list in hand differs from the last drawn list by.
struct Changes {
    /// The pixel rows of every primitive that was added, removed or changed, old or new.
    band: Option<(usize, usize)>,
    /// Whether one of them is in a static layer, so the cached background is no longer right.
    static_layer: bool,
    /// Whether the list has more rows than the state holds.
    too_big: bool,
}

fn widen(band: &mut Option<(usize, usize)>, span: u32) {
    if let Some((lo, hi)) = unpack_span(span) {
        *band = Some(match *band {
            Some((a, b)) => (a.min(lo), b.max(hi)),
            None => (lo, hi),
        });
    }
}

/// Compares the list with the last drawn list and records it in its place.
fn diff_and_record(l: &DisplayList, inc: &mut Incremental, height: i64) -> Changes {
    let mut out = Changes {
        band: None,
        static_layer: false,
        too_big: false,
    };
    for t in 0..TABLES {
        let n = table_len(l, t);
        let layers = layer_column(l, t);
        let (Some(hashes), Some(spans), Some(kept_layers), Some(old_len)) = (
            inc.hash.get_mut(t),
            inc.span.get_mut(t),
            inc.layer.get_mut(t),
            inc.len.get(t).copied(),
        ) else {
            out.too_big = true;
            continue;
        };
        if n > hashes.len() || layers.len() != n {
            out.too_big = true;
            continue;
        }
        for i in 0..n {
            let row = i as u32;
            let hash = row_hash(l, t, row);
            let layer = layers.get(i).copied().unwrap_or(0);
            let span = pack_span(rows_of_primitive(l, t, row), height);
            let (Some(h), Some(s), Some(k)) =
                (hashes.get_mut(i), spans.get_mut(i), kept_layers.get_mut(i))
            else {
                continue;
            };
            if i < old_len && *h == hash && *k == layer && *s == span {
                continue;
            }
            if i < old_len {
                widen(&mut out.band, *s);
                out.static_layer |= *k < STATIC_LAYERS;
            }
            widen(&mut out.band, span);
            out.static_layer |= layer < STATIC_LAYERS;
            (*h, *s, *k) = (hash, span, layer);
        }
        for i in n..old_len {
            if let (Some(s), Some(k)) = (spans.get(i), kept_layers.get(i)) {
                widen(&mut out.band, *s);
                out.static_layer |= *k < STATIC_LAYERS;
            }
        }
        if let Some(len) = inc.len.get_mut(t) {
            *len = n;
        }
    }
    out
}

/// Draws row `i` of table `t` on `c`.
fn draw_row(c: &mut Canvas<'_>, l: &DisplayList, t: usize, i: u32) {
    match t {
        RECTS => draw_rect_row(c, l, i),
        CIRCLES => draw_circle_row(c, l, i),
        POLYLINES => draw_polyline_row(c, l, i),
        LINES => draw_line_row(c, l, i),
        _ => draw_text_row(c, l, i),
    }
}

/// What a whole draw is made from: the row order, the cached background and the key it is cached
/// under.
pub struct Caches<'a> {
    pub scratch: &'a mut RasterScratch,
    pub cache: &'a mut StaticCache,
    pub key: &'a StaticKey,
}

/// [`rasterize_cached`], drawing only the rows that changed since the list this state holds when
/// that is possible. The pixels are those of drawing the whole list, and `Drawn` says which rows
/// of the buffer were written. The caller applies the session's brightness to those rows, and
/// takes the digest with [`frame_digest_incremental`].
pub fn rasterize_incremental(
    l: &DisplayList,
    spec: &FrameSpec,
    buf: &mut [u8],
    caches: &mut Caches<'_>,
    inc: &mut Incremental,
    brightness: Brightness,
) -> Result<Drawn, RenderError> {
    let Caches {
        scratch,
        cache,
        key,
    } = caches;
    prepare(l, spec, buf.len())?;
    let height = i64::from(spec.height);
    let usable = spec.height < u32::from(u16::MAX) && *spec == inc.spec;
    let was_valid = inc.valid && inc.brightness == Some(brightness);
    inc.valid = false;
    if !usable {
        inc.wholes += 1;
        inc.marks_valid = false;
        rasterize_cached(l, spec, buf, scratch, cache, key)?;
        return Ok(Drawn::Whole);
    }
    let changes = diff_and_record(l, inc, height);
    if changes.too_big {
        // The state could not hold the list: it is not the list's, so the next redraw is whole too.
        inc.wholes += 1;
        inc.marks_valid = false;
        rasterize_cached(l, spec, buf, scratch, cache, key)?;
        return Ok(Drawn::Whole);
    }
    if was_valid && !changes.static_layer {
        let drawn = match changes.band {
            // Nothing differs: the buffer already holds the frame.
            None => Some(Drawn::Rows { lo: 1, hi: 0 }),
            Some(rows) => redraw_band(l, spec, buf, cache, key, inc, rows),
        };
        if let Some(drawn) = drawn {
            if let Drawn::Rows { lo, hi } = drawn {
                if lo <= hi {
                    inc.dirty_from = inc.dirty_from.min(lo as usize);
                }
            }
            inc.valid = true;
            return Ok(drawn);
        }
    }
    inc.wholes += 1;
    rasterize_cached(l, spec, buf, scratch, cache, key)?;
    inc.dirty_from = 0;
    inc.valid = true;
    inc.brightness = Some(brightness);
    Ok(Drawn::Whole)
}

/// Draws the rows `lo..=hi` of the frame: the cached background there, then the primitives of the
/// other layers that can touch them. `None` when the background is not the one for `key` or a
/// table holds more primitives in the band than a band redraw visits; nothing was written then.
fn redraw_band(
    l: &DisplayList,
    spec: &FrameSpec,
    buf: &mut [u8],
    cache: &mut StaticCache,
    key: &StaticKey,
    inc: &mut Incremental,
    (lo, hi): (usize, usize),
) -> Option<Drawn> {
    let bg = background_rows(cache, key, frame_len(spec))?;
    for t in 0..TABLES {
        let x = inc.hits.get_mut(t)?;
        x.clear();
        // Room was made for one hit per row of the table, and a push never passes it.
        let room = inc.hash.get(t)?.len();
        let (layers, spans) = (inc.layer.get(t)?, inc.span.get(t)?);
        for i in 0..*inc.len.get(t)? {
            let (layer, span) = (*layers.get(i)?, *spans.get(i)?);
            if layer < STATIC_LAYERS {
                continue;
            }
            if unpack_span(span).is_some_and(|(a, b)| a <= hi && b >= lo) {
                if x.len() >= room {
                    return None;
                }
                x.push(i as u32);
            }
        }
    }
    let (stride, width) = (spec.stride as usize, spec.width as usize);
    for y in lo..=hi {
        let (from, to) = (y * stride, y * stride + width * 4);
        buf.get_mut(from..to)?.copy_from_slice(bg.get(from..to)?);
    }
    let mut c = Canvas {
        buf,
        w: i64::from(spec.width),
        h: i64::from(spec.height),
        stride: i64::from(spec.stride),
        lo: lo as i64,
        hi: hi as i64 + 1,
    };
    for layer in STATIC_LAYERS..MAX_LAYERS as u8 {
        for t in 0..TABLES {
            let (rows, layers) = (inc.hits.get(t)?, inc.layer.get(t)?);
            for &i in rows {
                if layers.get(i as usize) == Some(&layer) {
                    draw_row(&mut c, l, t, i);
                }
            }
        }
    }
    note_background_reused(cache);
    inc.bands += 1;
    Some(Drawn::Rows {
        lo: u32::try_from(lo).ok()?,
        hi: u32::try_from(hi).ok()?,
    })
}

/// [`crate::core::raster::frame_digest_with`], from the saved state above the rows that changed
/// since the last digest. `first` is the hasher a digest starts from; the same one every time.
pub fn frame_digest_incremental(
    spec: &FrameSpec,
    buf: &[u8],
    inc: &mut Incremental,
    first: Sha256,
) -> Result<Digest, RenderError> {
    check_frame(spec, buf.len())?;
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    let usable = *spec == inc.spec && inc.marks_valid && !inc.marks.is_empty();
    let mark = if usable {
        (inc.dirty_from.min(height) / MARK_ROWS).min(inc.marks.len() - 1)
    } else {
        0
    };
    let mut h = if mark == 0 {
        inc.marks.clear();
        inc.marks.push(first.clone());
        first
    } else {
        inc.marks.truncate(mark + 1);
        inc.marks.get(mark).cloned().ok_or(RenderError::Hash)?
    };
    inc.marks_valid = false;
    for (y, row) in buf
        .chunks_exact(stride)
        .take(height)
        .enumerate()
        .skip(mark * MARK_ROWS)
    {
        if y > mark * MARK_ROWS && y % MARK_ROWS == 0 && inc.marks.len() < inc.marks_rows {
            inc.marks.push(h.clone());
        }
        let visible = row
            .get(..width * 4)
            .ok_or(RenderError::BadFrame("short row"))?;
        h.update(visible).map_err(|_| RenderError::Hash)?;
    }
    inc.marks_valid = inc.marks.len() == (height - 1) / MARK_ROWS + 1;
    inc.dirty_from = height;
    Ok(h.finalize())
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
        push_rect, push_text, push_vertex, ListCaps,
    };
    use crate::core::profile::{apply_brightness, apply_brightness_rows, brightness_new};
    use crate::core::raster::{frame_digest, rasterize};
    use crate::core::raster_cache::{raster_scratch_new, static_cache_new};
    use crate::core::scene::view_new;

    const PAD: u8 = 0xAB;

    fn caps() -> ListCaps {
        ListCaps {
            lines: 600,
            rects: 300,
            circles: 300,
            polylines: 200,
            poly_vertices: 2000,
            texts: 300,
            text_bytes: 6000,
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

    /// One primitive, as a test builds a list from.
    #[derive(Clone, Debug)]
    enum Prim {
        Rect((i32, i32), (i32, i32), u8, u8),
        Circle((i32, i32), i32, u8, u8),
        Line((i32, i32), (i32, i32), u8, u8, u8),
        Poly(Vec<(i32, i32)>, bool, u8, u8, u8),
        Text((i32, i32), u8, u8, u8, u8, String),
    }

    fn rand_prim(s: &mut u64, w: u32, h: u32, lo: u8, hi: u8) -> Prim {
        let (xr, yr) = (u64::from(w) * 16 + 640, u64::from(h) * 16 + 640);
        let pt = |s: &mut u64| (below(s, xr) - 320, below(s, yr) - 320);
        let layer = lo + (xorshift(s) % u64::from(hi - lo)) as u8;
        let colour = 1 + (xorshift(s) % 9) as u8;
        match xorshift(s) % 6 {
            0 => Prim::Rect(pt(s), pt(s), colour, layer),
            1 => Prim::Circle(pt(s), below(s, 900), colour, layer),
            2 => Prim::Line(pt(s), pt(s), colour, layer, 1 + (xorshift(s) % 2) as u8),
            3 => {
                let n = 1 + xorshift(s) % 5;
                let v = (0..n).map(|_| pt(s)).collect();
                Prim::Poly(
                    v,
                    xorshift(s) % 2 == 0,
                    colour,
                    layer,
                    1 + (xorshift(s) % 2) as u8,
                )
            }
            _ => {
                let words = ["", "A", "ORD 123", "FIX-ONE", "\u{2191}x", "READY 12"];
                let word = words[(xorshift(s) % words.len() as u64) as usize];
                Prim::Text(
                    pt(s),
                    6 + (xorshift(s) % 14) as u8,
                    (xorshift(s) % 3) as u8,
                    colour,
                    layer,
                    word.to_owned(),
                )
            }
        }
    }

    fn push(l: &mut DisplayList, p: &Prim) {
        match p {
            Prim::Rect(a, b, c, y) => push_rect(l, *a, *b, *c, *y).unwrap(),
            Prim::Circle(a, r, c, y) => push_circle(l, *a, *r, *c, *y).unwrap(),
            Prim::Line(a, b, c, y, w) => push_line_w(l, *a, *b, *c, *y, *w).unwrap(),
            Prim::Poly(v, dashed, c, y, w) => {
                if *dashed {
                    begin_polyline_dashed(l, *c, *y, *w).unwrap();
                } else {
                    begin_polyline_w(l, *c, *y, *w).unwrap();
                }
                for (x, yy) in v {
                    push_vertex(l, *x, *yy).unwrap();
                }
            }
            Prim::Text(a, size, align, c, y, text) => {
                push_text(l, *a, *size, *align, *c, *y, text).unwrap();
            }
        }
    }

    fn build(model: &[Prim]) -> DisplayList {
        let mut l = list_new(caps()).unwrap();
        list_clear(&mut l);
        for p in model {
            push(&mut l, p);
        }
        l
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

    /// The rows of `buf` that differ from the empty frame `blank`.
    fn visible_rows_touched(spec: &FrameSpec, buf: &[u8], blank: &[u8]) -> Vec<usize> {
        let (w, stride) = (spec.width as usize, spec.stride as usize);
        buf.chunks_exact(stride)
            .zip(blank.chunks_exact(stride))
            .take(spec.height as usize)
            .enumerate()
            .filter(|(_, (row, empty))| row[..w * 4] != empty[..w * 4])
            .map(|(y, _)| y)
            .collect()
    }

    // REQ: OA-DSP-134
    #[test]
    fn the_rows_held_for_a_primitive_cover_every_row_it_writes() {
        let spec = FrameSpec {
            width: 90,
            height: 70,
            stride: 90 * 4 + 8,
        };
        let mut s = 0x1357_9BDF_2468_ACE1_u64;
        let mut tables = [0usize; TABLES];
        let mut blank = vec![0u8; frame_len(&spec)];
        rasterize(&build(&[]), &spec, &mut blank).unwrap();
        for _ in 0..4000 {
            let mut prim = rand_prim(&mut s, 90, 70, 0, 2);
            // Sizes and far-off coordinates the random draw does not reach.
            match (&mut prim, xorshift(&mut s) % 5) {
                (Prim::Circle(a, r, ..), 0) => {
                    *a = (
                        below(&mut s, 400_000) - 200_000,
                        below(&mut s, 400_000) - 200_000,
                    );
                    *r = below(&mut s, 400_000);
                }
                (Prim::Line(a, b, ..), 0) => {
                    *a = (
                        below(&mut s, 4_000_000) - 2_000_000,
                        below(&mut s, 4_000_000) - 2_000_000,
                    );
                    *b = (
                        below(&mut s, 4_000_000) - 2_000_000,
                        below(&mut s, 4_000_000) - 2_000_000,
                    );
                }
                (Prim::Rect(a, b, ..), 0) => {
                    *a = (i32::MIN, i32::MIN);
                    *b = (below(&mut s, 3000), below(&mut s, 3000));
                }
                _ => {}
            }
            let l = build(std::slice::from_ref(&prim));
            let mut buf = vec![0u8; frame_len(&spec)];
            rasterize(&l, &spec, &mut buf).unwrap();
            let touched = visible_rows_touched(&spec, &buf, &blank);
            let (t, kept) = match prim {
                Prim::Rect(..) => (RECTS, l.rects.x0.len()),
                Prim::Circle(..) => (CIRCLES, l.circles.x.len()),
                Prim::Poly(..) => (POLYLINES, l.polylines.start.len()),
                Prim::Line(..) => (LINES, l.lines.x0.len()),
                Prim::Text(..) => (4, l.texts.x.len()),
            };
            assert_eq!(kept, 1);
            tables[t] += 1;
            let span = pack_span(rows_of_primitive(&l, t, 0), i64::from(spec.height));
            let band = unpack_span(span);
            for y in &touched {
                assert!(
                    band.is_some_and(|(lo, hi)| lo <= *y && *y <= hi),
                    "{prim:?} wrote row {y}, held {band:?}"
                );
            }
        }
        assert!(tables.iter().all(|n| *n > 100), "{tables:?}");
    }

    // REQ: OA-DSP-134
    #[test]
    fn every_glyph_stroke_lies_within_the_rows_the_text_extent_assumes() {
        use crate::core::font::{strokes_of, GLYPHS, MAX_Y, MISSING};
        for g in GLYPHS {
            for st in g.strokes.iter().chain(MISSING) {
                assert!(st[1] <= MAX_Y && st[3] <= MAX_Y, "{:?}", g.ch);
            }
        }
        for ch in ['a', 'Z', '\u{0}', '\u{10FFFF}', 'é'] {
            for st in strokes_of(ch) {
                assert!(st[1] <= MAX_Y && st[3] <= MAX_Y);
            }
        }
    }

    fn mutate(model: &mut Vec<Prim>, s: &mut u64, w: u32, h: u32, static_n: usize) {
        match xorshift(s) % 7 {
            // A text near the bottom changes, as a console row does.
            0 | 1 => {
                let at = model.len() - 1 - below(s, 3) as usize;
                if let Some(Prim::Text(a, _, _, _, layer, text)) = model.get_mut(at) {
                    if *layer >= STATIC_LAYERS {
                        a.1 = (h as i32 - 10) * 16;
                        *text = format!("READY {}", xorshift(s) % 100);
                    }
                }
            }
            // One dynamic primitive moves.
            2 => {
                let at = static_n + below(s, (model.len() - static_n) as u64) as usize;
                let moved = rand_prim(s, w, h, STATIC_LAYERS, 16);
                if let Some(p) = model.get_mut(at) {
                    *p = moved;
                }
            }
            // One is added or the last is taken away.
            3 | 4 => {
                if model.len() > static_n + 1 && xorshift(s) % 2 == 0 {
                    model.pop();
                } else {
                    model.push(rand_prim(s, w, h, STATIC_LAYERS, 16));
                }
            }
            // A static primitive changes: the background is stale, the whole list is drawn.
            5 => {
                let at = below(s, static_n as u64) as usize;
                let changed = rand_prim(s, w, h, 0, STATIC_LAYERS);
                if let Some(p) = model.get_mut(at) {
                    *p = changed;
                }
            }
            // Nothing changes.
            _ => {}
        }
    }

    fn run_sequence(spec: FrameSpec, seed: u64, steps: usize, dim: u8) -> (u64, u64) {
        let (w, h) = (spec.width, spec.height);
        let mut s = seed;
        let static_n = 40;
        let mut model: Vec<Prim> = (0..static_n)
            .map(|_| rand_prim(&mut s, w, h, 0, STATIC_LAYERS))
            .collect();
        model.extend((0..120).map(|_| rand_prim(&mut s, w, h, STATIC_LAYERS, 16)));
        let key = key(spec);
        let b = brightness_new(dim).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        let mut buf = vec![PAD; frame_len(&spec)];
        let mut whole = vec![PAD; frame_len(&spec)];
        for step in 0..steps {
            mutate(&mut model, &mut s, w, h, static_n);
            let l = build(&model);
            let drawn = rasterize_incremental(
                &l,
                &spec,
                &mut buf,
                &mut Caches {
                    scratch: &mut scratch,

                    cache: &mut cache,

                    key: &key,
                },
                &mut inc,
                b,
            )
            .unwrap();
            match drawn {
                Drawn::Whole => apply_brightness(&spec, &mut buf, b).unwrap(),
                Drawn::Rows { lo, hi } if lo <= hi => {
                    apply_brightness_rows(&spec, &mut buf, b, lo as usize, hi as usize).unwrap();
                }
                Drawn::Rows { .. } => {}
            }
            let digest = frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
            rasterize(&l, &spec, &mut whole).unwrap();
            apply_brightness(&spec, &mut whole, b).unwrap();
            assert_eq!(buf, whole, "step {step} drew {drawn:?}");
            assert_eq!(digest, frame_digest(&spec, &whole).unwrap(), "step {step}");
        }
        incremental_counts(&inc)
    }

    // REQ: OA-DSP-134
    #[test]
    fn a_band_redraw_and_its_digest_equal_the_whole_draw_over_random_changes() {
        let mut bands = 0;
        let mut wholes = 0;
        for (i, (w, h, extra, dim)) in [
            (61u32, 47u32, 0u32, 100u8),
            (96, 300, 5, 100),
            (96, 300, 0, 80),
            (200, 160, 3, 100),
            (33, 90, 1, 100),
        ]
        .into_iter()
        .enumerate()
        {
            let spec = FrameSpec {
                width: w,
                height: h,
                stride: (w + extra) * 4,
            };
            let (b, whl) = run_sequence(spec, 0x9E37_79B9_7F4A_7C15 ^ i as u64, 160, dim);
            bands += b;
            wholes += whl;
        }
        // Both paths ran, and most changes were small ones.
        assert!(bands > 150 && wholes > 20, "{bands} bands, {wholes} whole");
    }

    // REQ: OA-DSP-134
    #[test]
    fn a_digest_from_a_saved_state_equals_the_whole_digest_for_a_change_at_any_row() {
        for (w, h, extra) in [(37u32, 100u32, 0u32), (64, 33, 2), (16, 16, 0), (5, 17, 0)] {
            let spec = FrameSpec {
                width: w,
                height: h,
                stride: (w + extra) * 4,
            };
            let mut s = 99u64 ^ u64::from(h);
            let mut buf: Vec<u8> = (0..frame_len(&spec))
                .map(|_| xorshift(&mut s) as u8)
                .collect();
            let mut inc = incremental_new(&caps(), &spec).unwrap();
            let whole = frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
            assert_eq!(whole, frame_digest(&spec, &buf).unwrap());
            for row in 0..h as usize {
                let at =
                    row * spec.stride as usize + (xorshift(&mut s) as usize % (w as usize * 4));
                buf[at] ^= 0x5A;
                inc.dirty_from = inc.dirty_from.min(row);
                let digest =
                    frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
                assert_eq!(
                    digest,
                    frame_digest(&spec, &buf).unwrap(),
                    "row {row} of {h}"
                );
            }
            // A digest with nothing changed is the same digest.
            let again = frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
            assert_eq!(again, frame_digest(&spec, &buf).unwrap());
        }
    }

    // REQ: OA-DSP-134
    #[test]
    fn a_buffer_written_some_other_way_is_drawn_whole_and_a_band_of_the_frame_is_never_trusted() {
        let spec = FrameSpec {
            width: 64,
            height: 64,
            stride: 256,
        };
        let key = key(spec);
        let model = vec![Prim::Text((16, 16 * 40), 8, 0, 3, 7, "A".into())];
        let l = build(&model);
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        let mut buf = vec![0u8; frame_len(&spec)];
        let first = rasterize_incremental(
            &l,
            &spec,
            &mut buf,
            &mut Caches {
                scratch: &mut scratch,

                cache: &mut cache,

                key: &key,
            },
            &mut inc,
            b,
        )
        .unwrap();
        assert_eq!(first, Drawn::Whole);
        buf.fill(0x11);
        incremental_invalidate(&mut inc);
        let second = rasterize_incremental(
            &l,
            &spec,
            &mut buf,
            &mut Caches {
                scratch: &mut scratch,

                cache: &mut cache,

                key: &key,
            },
            &mut inc,
            b,
        )
        .unwrap();
        assert_eq!(second, Drawn::Whole);
        let mut whole = vec![0u8; frame_len(&spec)];
        rasterize(&l, &spec, &mut whole).unwrap();
        assert_eq!(buf, whole);
        // A change of brightness is a change of every pixel.
        let dim = brightness_new(80).unwrap();
        let third = rasterize_incremental(
            &l,
            &spec,
            &mut buf,
            &mut Caches {
                scratch: &mut scratch,

                cache: &mut cache,

                key: &key,
            },
            &mut inc,
            dim,
        )
        .unwrap();
        assert_eq!(third, Drawn::Whole);
    }

    fn fixed_world() -> (FrameSpec, StaticKey, DisplayList) {
        let spec = FrameSpec {
            width: 100,
            height: 120,
            stride: 100 * 4 + 4,
        };
        let model = vec![
            // A static line, and a dynamic text at row 40 and one at row 100.
            Prim::Line((0, 0), (1600, 1920), 3, 1, 1),
            Prim::Text((16, 40 * 16), 8, 0, 4, 7, "ABC".into()),
            Prim::Text((16, 100 * 16), 8, 0, 5, 7, "READY 1".into()),
        ];
        (spec, key(spec), build(&model))
    }

    // REQ: OA-DSP-134
    #[test]
    fn the_band_is_the_rows_of_the_old_and_the_new_primitive_exactly() {
        let (spec, key, mut l) = fixed_world();
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        let mut buf = vec![0u8; frame_len(&spec)];
        let draw = |l: &DisplayList,
                    buf: &mut Vec<u8>,
                    scratch: &mut RasterScratch,
                    cache: &mut StaticCache,
                    inc: &mut Incremental| {
            rasterize_incremental(
                l,
                &spec,
                buf,
                &mut Caches {
                    scratch,
                    cache,
                    key: &key,
                },
                inc,
                b,
            )
            .unwrap()
        };
        assert_eq!(
            draw(&l, &mut buf, &mut scratch, &mut cache, &mut inc),
            Drawn::Whole
        );
        // The same list again: nothing to draw, and nothing marked as changed.
        inc.dirty_from = 120;
        assert_eq!(
            draw(&l, &mut buf, &mut scratch, &mut cache, &mut inc),
            Drawn::Rows { lo: 1, hi: 0 }
        );
        assert_eq!(inc.dirty_from, 120);
        // The text at row 100 changes its words: rows 100 - 2 to 100 + 9 + 2, old and new alike
        // (size 8: the glyphs reach 7 * 8 * 16 / 6 = 149 sixteenths, 9 rows, below the anchor).
        let at = l.texts.len.len() - 1;
        l.texts.colour[at] = 6;
        assert_eq!(
            draw(&l, &mut buf, &mut scratch, &mut cache, &mut inc),
            Drawn::Rows { lo: 98, hi: 111 }
        );
        assert_eq!(inc.dirty_from, 98);
        assert_eq!(incremental_counts(&inc), (1, 1));
        // Two changes: the band spans both, 38 to 111.
        l.texts.colour[at - 1] = 6;
        l.texts.colour[at] = 5;
        assert_eq!(
            draw(&l, &mut buf, &mut scratch, &mut cache, &mut inc),
            Drawn::Rows { lo: 38, hi: 111 }
        );
        assert_eq!(inc.dirty_from, 38);
        // The background was served from the cache each time and drawn once.
        let stats = crate::core::raster_cache::static_cache_stats(&cache);
        assert_eq!((stats.hits, stats.misses), (2, 1), "{stats:?}");
        // A static layer changing draws the whole list.
        l.lines.x1[0] = 800;
        assert_eq!(
            draw(&l, &mut buf, &mut scratch, &mut cache, &mut inc),
            Drawn::Whole
        );
        assert_eq!(inc.dirty_from, 0);
        let mut whole = vec![0u8; frame_len(&spec)];
        rasterize(&l, &spec, &mut whole).unwrap();
        assert_eq!(buf, whole);
    }

    // REQ: OA-DSP-134
    #[test]
    fn a_list_larger_than_the_state_is_drawn_whole_and_the_state_is_not_trusted_after() {
        let (spec, key, l) = fixed_world();
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let small = ListCaps { texts: 1, ..caps() };
        let mut inc = incremental_new(&small, &spec).unwrap();
        let mut buf = vec![0u8; frame_len(&spec)];
        for _ in 0..2 {
            let drawn = rasterize_incremental(
                &l,
                &spec,
                &mut buf,
                &mut Caches {
                    scratch: &mut scratch,

                    cache: &mut cache,

                    key: &key,
                },
                &mut inc,
                b,
            )
            .unwrap();
            assert_eq!(drawn, Drawn::Whole);
        }
        assert_eq!(incremental_counts(&inc), (0, 2));
        let mut whole = vec![0u8; frame_len(&spec)];
        rasterize(&l, &spec, &mut whole).unwrap();
        assert_eq!(buf, whole);
    }

    // REQ: OA-DSP-134
    #[test]
    fn the_brightness_of_rows_dims_exactly_those_rows() {
        let spec = FrameSpec {
            width: 5,
            height: 6,
            stride: 5 * 4 + 8,
        };
        let b = brightness_new(70).unwrap();
        let mut source = vec![0u8; frame_len(&spec)];
        let mut s = 7u64;
        for (i, byte) in source.iter_mut().enumerate() {
            *byte = if i % 4 == 3 {
                0
            } else {
                [0x00, 0x58, 0xA0, 0xFF][xorshift(&mut s) as usize % 4]
            };
        }
        let mut all = source.clone();
        apply_brightness(&spec, &mut all, b).unwrap();
        for (lo, hi) in [(0usize, 5usize), (2, 3), (4, 4), (5, 5), (0, 0), (3, 99)] {
            let mut part = source.clone();
            apply_brightness_rows(&spec, &mut part, b, lo, hi).unwrap();
            for (y, (got, (dimmed, plain))) in part
                .chunks_exact(28)
                .zip(all.chunks_exact(28).zip(source.chunks_exact(28)))
                .enumerate()
            {
                let want = if lo <= y && y <= hi { dimmed } else { plain };
                assert_eq!(got, want, "rows {lo}..={hi}, row {y}");
            }
        }
        // An empty range, and full brightness, change nothing.
        let mut same = source.clone();
        apply_brightness_rows(&spec, &mut same, b, 3, 2).unwrap();
        apply_brightness_rows(&spec, &mut same, brightness_new(100).unwrap(), 0, 5).unwrap();
        assert_eq!(same, source);
    }
}
