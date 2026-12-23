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
    at, background_hash, background_rows, draw_circle_row, draw_line_row, draw_polyline_row,
    draw_rect_row, draw_text_row, hash_circle, hash_line, hash_polyline, hash_rect, hash_text,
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

/// Frames that can be shown before their digest is taken (a command's tool entry and its console row).
pub const HELD_MAX: usize = 2;

/// The saved rows of a held frame are at most this fraction of the frame's rows; a frame whose
/// later redraws change more is hashed when they do.
const HELD_ROWS_DIV: usize = 8;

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
    /// Rows each table has room for. The three tables above are reserved to this and grow to the
    /// longest list drawn (a push never passes the room), so the pages of rows no list reaches
    /// are never touched.
    room: [usize; TABLES],
    /// Rows of each table the last draw held.
    len: [usize; TABLES],
    hits: [Vec<u32>; TABLES],
    /// Whether the rows above are those of the buffer's pixels, for `spec` and `brightness`.
    valid: bool,
    /// The hash of the static content the cached background held when the whole list was last
    /// drawn. A band redraw copies its rows from that background, so it needs the same one.
    static_hash: u64,
    spec: FrameSpec,
    brightness: Option<Brightness>,
    /// The hasher's state before row `MARK_ROWS * k` of the frame last hashed, for each `k`.
    marks: Vec<Sha256>,
    /// How many states `marks` has room for (made once; a push never passes it).
    marks_rows: usize,
    marks_valid: bool,
    /// The first pixel row changed since the digest was last taken.
    dirty_from: usize,
    /// How many rows the last digest hashed (the rest came from a saved state).
    hashed_rows: usize,
    /// Redraws that drew a band, and those that drew the whole list, since the state was made.
    bands: u64,
    wholes: u64,
    /// Frames drawn and not yet hashed, oldest first; see [`incremental_hold`].
    held: Vec<Held>,
    /// How many of `held` are in use.
    held_len: usize,
    /// Rows of a held frame that may be saved; none while holding is off.
    held_rows: usize,
    /// A test's way to make the next digests of held frames fail.
    fail_held: bool,
}

/// A frame whose digest is taken later. The buffer moves on by redrawing bands; the rows a band
/// is about to overwrite are saved first, so the frame is still the buffer with those rows put
/// back.
struct Held {
    /// The first saved row, and how many are saved (the rows `top..top + rows` of the frame as it
    /// was). No rows saved means the buffer is still that frame.
    top: usize,
    rows: usize,
    saved: Vec<u8>,
    first: Sha256,
    /// The digest, once a draw that saved nothing needed it taken.
    done: Option<Result<Digest, RenderError>>,
}

/// How many redraws drew a band and how many drew the whole list.
pub fn incremental_counts(inc: &Incremental) -> (u64, u64) {
    (inc.bands, inc.wholes)
}

/// Allocates the state for lists of at most `caps` rows and frames of `spec`.
pub fn incremental_new(caps: &ListCaps, spec: &FrameSpec) -> Result<Incremental, RenderError> {
    fn table<T>(n: usize) -> Result<Vec<T>, RenderError> {
        let mut v = Vec::new();
        v.try_reserve_exact(n)
            .map_err(|_| RenderError::BadFrame("incremental state could not be allocated"))?;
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
            *x = table(n as usize)?;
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
        room: rows,
        len: [0; TABLES],
        hits,
        valid: false,
        spec: *spec,
        brightness: None,
        marks,
        marks_rows,
        marks_valid: false,
        dirty_from: 0,
        hashed_rows: 0,
        bands: 0,
        wholes: 0,
        held: Vec::new(),
        held_len: 0,
        held_rows: 0,
        fail_held: false,
        static_hash: 0,
    })
}

/// The state of a display that never redraws a band: no room for any row and none for the digest's
/// saved states, so every draw is the whole list and every digest hashes the whole frame, with the
/// same pixels and digests. For a run that gives up the cached background a band is copied from.
pub fn incremental_none(spec: &FrameSpec) -> Incremental {
    Incremental {
        hash: Default::default(),
        span: Default::default(),
        layer: Default::default(),
        room: [0; TABLES],
        len: [0; TABLES],
        hits: Default::default(),
        valid: false,
        spec: *spec,
        brightness: None,
        marks: Vec::new(),
        marks_rows: 0,
        marks_valid: false,
        dirty_from: 0,
        hashed_rows: 0,
        bands: 0,
        wholes: 0,
        held: Vec::new(),
        held_len: 0,
        held_rows: 0,
        fail_held: false,
        static_hash: 0,
    }
}

/// The rows of the list the tables have room for, and the digest states `marks` has room for;
/// both zero for a state made by [`incremental_none`].
pub fn incremental_room(inc: &Incremental) -> (usize, usize) {
    (inc.room.iter().sum(), inc.marks_rows)
}

/// Makes room, once, for [`HELD_MAX`] frames to be held. Without it [`incremental_hold`] holds
/// nothing and every digest is taken at once.
pub fn incremental_hold_enable(inc: &mut Incremental) -> Result<(), RenderError> {
    if inc.held_rows != 0 {
        return Ok(());
    }
    let rows = (inc.spec.height as usize / HELD_ROWS_DIV).max(1);
    let bytes = rows
        .checked_mul(inc.spec.stride as usize)
        .ok_or(RenderError::BadFrame("held rows exceed usize"))?;
    let mut held = Vec::new();
    held.try_reserve_exact(HELD_MAX)
        .map_err(|_| RenderError::BadFrame("held frames could not be allocated"))?;
    for _ in 0..HELD_MAX {
        let mut saved = Vec::new();
        saved
            .try_reserve_exact(bytes)
            .map_err(|_| RenderError::BadFrame("held frames could not be allocated"))?;
        held.push(Held {
            top: 0,
            rows: 0,
            saved,
            first: Sha256::new(),
            done: None,
        });
    }
    inc.held = held;
    inc.held_len = 0;
    inc.held_rows = rows;
    Ok(())
}

/// Holds the frame now in the buffer: its digest is taken by [`incremental_take`], from the
/// buffer and the rows later redraws saved. False when nothing can be held (holding is off or
/// [`HELD_MAX`] frames are held), and the caller takes the digest itself.
pub fn incremental_hold(inc: &mut Incremental, first: Sha256) -> bool {
    // `held` is empty until enabled and has exactly `HELD_MAX` frames after.
    let at = inc.held_len;
    let Some(h) = inc.held.get_mut(at) else {
        return false;
    };
    h.top = 0;
    h.rows = 0;
    h.saved.clear();
    h.first = first;
    h.done = None;
    inc.held_len += 1;
    true
}

/// Makes the digests of the frames held from now on fail, so a test can drive a failure that has
/// no other cause. Nothing in the product calls it.
#[doc(hidden)]
pub fn incremental_fail_held(inc: &mut Incremental, on: bool) {
    inc.fail_held = on;
}

/// How many frames are held.
pub fn incremental_held(inc: &Incremental) -> usize {
    inc.held_len
}

/// The digest of a held frame: the buffer's rows, with its saved rows in place of the same rows.
fn held_digest(spec: &FrameSpec, buf: &[u8], h: &Held) -> Result<Digest, RenderError> {
    check_frame(spec, buf.len())?;
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    let mut hasher = h.first.clone();
    for (y, row) in buf.chunks_exact(stride).take(height).enumerate() {
        let from = if y >= h.top && y - h.top < h.rows {
            h.saved.get((y - h.top) * stride..(y - h.top + 1) * stride)
        } else {
            Some(row)
        };
        let visible = from
            .and_then(|r| r.get(..width * 4))
            .ok_or(RenderError::BadFrame("short row"))?;
        hasher.update(visible).map_err(|_| RenderError::Hash)?;
    }
    Ok(hasher.finalize())
}

/// Before the rows `top..=bottom` of the buffer are overwritten: every held frame keeps the rows it
/// will need, and one that would need more than it has room for is hashed now.
fn held_before_rows(
    inc: &mut Incremental,
    spec: &FrameSpec,
    buf: &[u8],
    top: usize,
    bottom: usize,
) {
    let stride = spec.stride as usize;
    let max_rows = inc.held_rows;
    for h in inc.held.iter_mut().take(inc.held_len) {
        if h.done.is_some() {
            continue;
        }
        let (new_lo, new_hi) = if h.rows == 0 {
            (top, bottom)
        } else {
            (top.min(h.top), bottom.max(h.top + h.rows - 1))
        };
        let new_rows = new_hi - new_lo + 1;
        if new_rows > max_rows {
            h.done = Some(held_digest(spec, buf, h));
            h.rows = 0;
            h.saved.clear();
            continue;
        }
        let copy = |rows: std::ops::Range<usize>, into: &mut Vec<u8>, at: usize| {
            let from = buf.get(rows.start * stride..rows.end * stride);
            if let (Some(from), Some(to)) = (
                from,
                into.get_mut(at * stride..at * stride + (rows.end - rows.start) * stride),
            ) {
                to.copy_from_slice(from);
            }
        };
        if h.rows == 0 {
            h.saved.resize(new_rows * stride, 0);
            copy(top..bottom + 1, &mut h.saved, 0);
        } else {
            let (old_lo, old_rows) = (h.top, h.rows);
            h.saved.resize(new_rows * stride, 0);
            h.saved
                .copy_within(0..old_rows * stride, (old_lo - new_lo) * stride);
            copy(new_lo..old_lo, &mut h.saved, 0);
            copy(
                old_lo + old_rows..new_hi + 1,
                &mut h.saved,
                old_lo + old_rows - new_lo,
            );
        }
        h.top = new_lo;
        h.rows = new_rows;
    }
}

/// Before the whole buffer is written some other way: every held frame is hashed now.
pub fn incremental_resolve_held(inc: &mut Incremental, spec: &FrameSpec, buf: &[u8]) {
    for h in inc.held.iter_mut().take(inc.held_len) {
        if h.done.is_none() {
            h.done = Some(held_digest(spec, buf, h));
            h.rows = 0;
            h.saved.clear();
        }
    }
}

/// The digests of the held frames, oldest first, and nothing is held after. The frame that is
/// still the buffer is hashed from the saved states above the rows changed since the last digest
/// (as [`frame_digest_incremental`]); the others from the buffer and their saved rows.
pub fn incremental_take(
    inc: &mut Incremental,
    spec: &FrameSpec,
    buf: &[u8],
    out: &mut [Option<Result<Digest, RenderError>>; HELD_MAX],
) {
    let mut current: Option<Result<Digest, RenderError>> = None;
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = None;
        if i >= inc.held_len {
            continue;
        }
        let (done, rows, first) = match inc.held.get_mut(i) {
            Some(h) => (h.done.take(), h.rows, h.first.clone()),
            None => continue,
        };
        *slot = Some(if inc.fail_held {
            Err(RenderError::Hash)
        } else if let Some(d) = done {
            d
        } else if rows == 0 {
            // The buffer is this frame, and so it is for every frame held after it that was not
            // overwritten either: one digest.
            current
                .get_or_insert_with(|| frame_digest_incremental(spec, buf, inc, first))
                .clone()
        } else {
            match inc.held.get(i) {
                Some(h) => held_digest(spec, buf, h),
                None => Err(RenderError::Hash),
            }
        });
    }
    for h in inc.held.iter_mut().take(inc.held_len) {
        h.rows = 0;
        h.saved.clear();
    }
    inc.held_len = 0;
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
        (Ok(a), Ok(b)) if lo <= hi => u32::from(a) + (u32::from(b) << 16),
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
        let (Some(hashes), Some(spans), Some(kept_layers), Some(old_len), Some(room)) = (
            inc.hash.get_mut(t),
            inc.span.get_mut(t),
            inc.layer.get_mut(t),
            inc.len.get(t).copied(),
            inc.room.get(t).copied(),
        ) else {
            out.too_big = true;
            continue;
        };
        if n > room || layers.len() != n {
            out.too_big = true;
            continue;
        }
        for i in 0..n {
            let row = i as u32;
            let hash = row_hash(l, t, row);
            let layer = layers.get(i).copied().unwrap_or(0);
            let span = pack_span(rows_of_primitive(l, t, row), height);
            if i == hashes.len() {
                // The longest list so far; the room was made for `n`, so these do not allocate.
                hashes.push(0);
                spans.push(0);
                kept_layers.push(0);
            }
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
        incremental_resolve_held(inc, spec, buf);
        rasterize_cached(l, spec, buf, scratch, cache, key)?;
        return Ok(Drawn::Whole);
    }
    let changes = diff_and_record(l, inc, height);
    if changes.too_big {
        // The state could not hold the list: it is not the list's, so the next redraw is whole too.
        inc.wholes += 1;
        inc.marks_valid = false;
        incremental_resolve_held(inc, spec, buf);
        rasterize_cached(l, spec, buf, scratch, cache, key)?;
        return Ok(Drawn::Whole);
    }
    // The background must still be the one the whole draw left: if another draw shared the
    // cache and changed it, its rows are not those of this list, and the list is drawn whole.
    if was_valid && !changes.static_layer && background_hash(cache) == inc.static_hash {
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
    incremental_resolve_held(inc, spec, buf);
    rasterize_cached(l, spec, buf, scratch, cache, key)?;
    inc.static_hash = background_hash(cache);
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
        let room = *inc.room.get(t)?;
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
    held_before_rows(inc, spec, buf, lo, hi);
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
        // A state with no room for saved states (`incremental_none`) keeps none.
        if inc.marks_rows > 0 {
            inc.marks.push(first.clone());
        }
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
    inc.hashed_rows = height - mark * MARK_ROWS;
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

    // REQ: OA-DSP-142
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

    // REQ: OA-DSP-142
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

    /// A scope of `tracks` tracks (a circle, a leader line and a tag) on a static map, at
    /// `w` x `h`: what the console draws, in the layers it draws them in.
    fn scope_model(w: u32, h: u32, tracks: u32) -> Vec<Prim> {
        let (w, h) = (w as i32 * 16, h as i32 * 16);
        let mut m = vec![
            Prim::Rect((16, 16), (w - 16, h - 16), 2, 1),
            Prim::Line((0, 0), (w, h), 3, 1, 1),
            Prim::Poly(
                vec![(w / 4, h / 4), (w / 2, h / 3), (w / 3, h / 2)],
                false,
                3,
                2,
                1,
            ),
        ];
        for t in 0..tracks as i32 {
            let (x, y) = (320 + (t * 977) % (w - 640), 320 + (t * 1553) % (h - 640));
            m.push(Prim::Circle((x, y), 48, 4, 8));
            m.push(Prim::Line((x, y), (x + 200, y - 120), 4, 8, 1));
            m.push(Prim::Text(
                (x + 210, y - 120),
                8,
                0,
                4,
                9,
                format!("AAL{t:03}"),
            ));
        }
        m
    }

    // Derivation: at the console's two real sizes a scope list changes the way the console's does:
    // every track moves, one track takes the alert colour and gives it back, a banner and its
    // box appear at the top and go, a track is inserted in the middle of the list and another
    // taken out (every index after it shifts), two tracks swap places, and a static line moves
    // (a whole draw). Each frame is drawn by rows and by the whole list; the pixels and the
    // digests are equal, and most of the steps are bands, so it is the band path that is checked.
    // REQ: OA-DSP-142
    #[test]
    fn a_region_redraw_equals_a_full_redraw_at_the_real_sizes_through_the_console_changes() {
        for (w, h) in [(800u32, 600u32), (3840, 2160)] {
            let spec = FrameSpec {
                width: w,
                height: h,
                stride: w * 4,
            };
            let key = key(spec);
            let b = brightness_new(100).unwrap();
            let mut scratch = raster_scratch_new(&caps()).unwrap();
            let mut cache = static_cache_new(&spec).unwrap();
            let mut inc = incremental_new(&caps(), &spec).unwrap();
            incremental_hold_enable(&mut inc).unwrap();
            let mut buf = vec![0u8; frame_len(&spec)];
            let mut whole = vec![0u8; frame_len(&spec)];
            let mut model = scope_model(w, h, 100);
            let banner = [
                Prim::Rect((16, 16), (w as i32 * 16 - 16, 16 * 40), 9, 12),
                Prim::Text((64, 16 * 12), 20, 1, 9, 13, "SURV FAILED".into()),
            ];
            for step in 0..14 {
                match step {
                    // Every track moves a little.
                    1..=3 => {
                        for p in model.iter_mut().skip(3) {
                            match p {
                                Prim::Circle(c, ..) => c.0 += 40,
                                Prim::Line(a, b, ..) => {
                                    a.0 += 40;
                                    b.0 += 40;
                                }
                                Prim::Text(a, ..) => a.0 += 40,
                                _ => {}
                            }
                        }
                    }
                    // One track takes the alert colour.
                    4 => {
                        for p in model.iter_mut().skip(3).take(3) {
                            match p {
                                Prim::Circle(.., c, _)
                                | Prim::Line(.., c, _, _)
                                | Prim::Text(.., c, _, _) => *c = 9,
                                _ => {}
                            }
                        }
                    }
                    5 => model.extend(banner.iter().cloned()),
                    6 => model.truncate(model.len() - 2),
                    // A track is put in the middle of the list.
                    7 => {
                        let mid = 3 + 3 * 50;
                        let t = scope_model(w, h, 1);
                        for (i, p) in t.into_iter().skip(3).enumerate() {
                            model.insert(mid + i, p);
                        }
                    }
                    // A track in the middle is taken out.
                    8 => {
                        model.drain(3 + 3 * 20..3 + 3 * 21);
                    }
                    // Two tracks change places.
                    9 => {
                        for i in 0..3 {
                            model.swap(3 + 3 * 10 + i, 3 + 3 * 60 + i);
                        }
                    }
                    // The alert colour goes again.
                    10 => {
                        for p in model.iter_mut().skip(3).take(3) {
                            match p {
                                Prim::Circle(.., c, _)
                                | Prim::Line(.., c, _, _)
                                | Prim::Text(.., c, _, _) => *c = 4,
                                _ => {}
                            }
                        }
                    }
                    // A static line moves: the background is drawn again.
                    11 => {
                        if let Prim::Line(_, b, ..) = &mut model[1] {
                            b.0 -= 160;
                        }
                    }
                    _ => {}
                }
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
                if step == 11 {
                    assert_eq!(
                        drawn,
                        Drawn::Whole,
                        "{w}x{h}: a static change draws the list whole"
                    );
                }
                let digest =
                    frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
                rasterize(&l, &spec, &mut whole).unwrap();
                assert!(buf == whole, "{w}x{h} step {step} drew {drawn:?}");
                assert_eq!(
                    digest,
                    frame_digest(&spec, &whole).unwrap(),
                    "{w}x{h} step {step}"
                );
            }
            let (bands, wholes) = incremental_counts(&inc);
            assert!(
                bands >= 10 && wholes <= 3,
                "{w}x{h}: {bands} bands, {wholes} wholes"
            );
        }
    }

    // REQ: OA-DSP-142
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

    // REQ: OA-DSP-142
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

    // REQ: OA-DSP-142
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

    // REQ: OA-DSP-142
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

    // Derivation: the background is drawn from the static layers of one list. If another draw
    // shares the cache and leaves the background of a list with another line, a band of this list
    // copied from it would hold that line; the redraw is whole instead, and its pixels are those
    // of drawing the list alone. With nothing else drawn on the cache the next change is a band.
    // REQ: OA-DSP-142
    #[test]
    fn a_background_another_draw_replaced_is_not_copied_from_and_the_list_is_drawn_whole() {
        let (spec, key, mut l) = fixed_world();
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        let mut buf = vec![0u8; frame_len(&spec)];
        let mut draw = |l: &DisplayList, buf: &mut Vec<u8>, cache: &mut StaticCache| {
            rasterize_incremental(
                l,
                &spec,
                buf,
                &mut Caches {
                    scratch: &mut scratch,
                    cache,
                    key: &key,
                },
                &mut inc,
                b,
            )
            .unwrap()
        };
        assert_eq!(draw(&l, &mut buf, &mut cache), Drawn::Whole);
        l.texts.colour[1] = 6;
        assert!(matches!(draw(&l, &mut buf, &mut cache), Drawn::Rows { .. }));
        // Another list is drawn on the same cache: its static line is the background now.
        let mut other = l.clone();
        other.lines.x1[0] = 800;
        let mut scratch2 = raster_scratch_new(&caps()).unwrap();
        let mut aside = vec![0u8; frame_len(&spec)];
        rasterize_cached(&other, &spec, &mut aside, &mut scratch2, &mut cache, &key).unwrap();
        l.texts.colour[1] = 7;
        assert_eq!(draw(&l, &mut buf, &mut cache), Drawn::Whole);
        let mut whole = vec![0u8; frame_len(&spec)];
        rasterize(&l, &spec, &mut whole).unwrap();
        assert_eq!(buf, whole);
        // The whole draw made the background this list's again.
        l.texts.colour[1] = 4;
        assert!(matches!(draw(&l, &mut buf, &mut cache), Drawn::Rows { .. }));
    }

    // REQ: OA-DSP-142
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

    // Derivation: a state made for `caps()` and an 80-row frame holds, per table, 8 (hash) + 4 (span)
    // + 1 (layer) + 4 (hit) bytes a row, for 300 rects, 300 circles, 200 polylines, 600 lines and 300
    // texts (1,700 rows), and 80 / 16 + 2 = 7 saved digest states; all of it reserved and none of it
    // filled until a list is drawn. The state of a display that redraws no band has none of it.
    // REQ: OA-DSP-142
    #[test]
    fn a_state_made_for_region_redraw_has_room_for_its_tables_and_one_made_for_none_has_none() {
        let spec = FrameSpec {
            width: 5,
            height: 80,
            stride: 24,
        };
        let made = incremental_new(&caps(), &spec).unwrap();
        assert_eq!(incremental_room(&made), (1_700, 7));
        assert_eq!(made.hash[3].capacity(), 600);
        assert_eq!(made.span[3].capacity(), 600);
        assert_eq!(made.layer[3].capacity(), 600);
        assert_eq!(made.hits[3].capacity(), 600);
        assert_eq!(made.marks.capacity(), 7);
        // Reserved, not touched: no row is held until a list is drawn.
        assert!(made.hash.iter().all(|v| v.is_empty()));
        let none = incremental_none(&spec);
        assert_eq!(incremental_room(&none), (0, 0));
        let bytes: usize = none
            .hash
            .iter()
            .map(|v| v.capacity() * 8)
            .chain(none.hits.iter().map(|v| v.capacity() * 4))
            .chain(none.span.iter().map(|v| v.capacity()))
            .chain(none.layer.iter().map(|v| v.capacity()))
            .chain([none.marks.capacity(), none.held.capacity()])
            .sum();
        assert_eq!(bytes, 0);
    }

    // Derivation: with no room for any row every non-empty list is too big for the state, so each
    // draw is whole and counted, no table or saved digest state is ever made, and the pixels and
    // the digest are those of the whole draw; the same unchanged list on a state made for it is
    // drawn whole once and then found to differ from the buffer in no row.
    // REQ: OA-DSP-142
    #[test]
    fn a_state_made_for_none_draws_every_frame_whole_to_the_same_pixels_and_digest() {
        let (spec, key, l) = fixed_world();
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut none = incremental_none(&spec);
        let mut made = incremental_new(&caps(), &spec).unwrap();
        let mut whole = vec![0u8; frame_len(&spec)];
        rasterize(&l, &spec, &mut whole).unwrap();
        for (inc, counts) in [(&mut none, (0, 3)), (&mut made, (0, 1))] {
            let mut buf = vec![0u8; frame_len(&spec)];
            let mut draws = Vec::new();
            for _ in 0..3 {
                draws.push(
                    rasterize_incremental(
                        &l,
                        &spec,
                        &mut buf,
                        &mut Caches {
                            scratch: &mut scratch,
                            cache: &mut cache,
                            key: &key,
                        },
                        inc,
                        b,
                    )
                    .unwrap(),
                );
                assert_eq!(buf, whole);
                let digest = frame_digest_incremental(&spec, &buf, inc, Sha256::new()).unwrap();
                assert_eq!(digest, frame_digest(&spec, &whole).unwrap());
            }
            assert_eq!(incremental_counts(inc), counts);
            assert_eq!(draws[0], Drawn::Whole);
        }
        assert_eq!(incremental_room(&none), (0, 0));
        assert!(none.hash.iter().all(|v| v.capacity() == 0));
        assert!(none.marks.capacity() == 0 && none.marks.is_empty());
        // The state made for rows holds as many as the list has, no more.
        assert_eq!(made.hash.iter().map(Vec::len).sum::<usize>(), 3);
    }

    // REQ: OA-DSP-142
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
        // An empty range, and full brightness, change nothing (a range running backwards must not
        // be worked out as rows).
        let mut same = source.clone();
        apply_brightness_rows(&spec, &mut same, b, 3, 2).unwrap();
        apply_brightness_rows(&spec, &mut same, b, 5, 1).unwrap();
        apply_brightness_rows(&spec, &mut same, brightness_new(100).unwrap(), 0, 5).unwrap();
        assert_eq!(same, source);
    }

    fn text_prim(y_px: i32, layer: u8) -> Prim {
        Prim::Text((16, y_px * 16), 8, 0, 3, layer, "AB".into())
    }

    // Derivation: a row is held as the figure `y >> 4` of its sixteenths, widened by a margin per
    // kind: a rectangle 1, a circle its radius (rounded up from sixteenths by adding 8) and 1,
    // a polyline 3, a line 2, a text 2 above and 2 below the depth of its glyphs
    // (MAX_Y 7 * size * 16 / CAP_HEIGHT 6 sixteenths).
    // REQ: OA-DSP-142
    #[test]
    fn the_rows_held_for_each_kind_of_primitive_are_exact() {
        let l = build(&[
            Prim::Rect((0, 16 * 30), (50, 16 * 10), 3, 8),
            Prim::Circle((0, 16 * 50), 16 * 6, 3, 8),
            Prim::Poly(
                vec![(0, 16 * 10), (5, 16 * 40), (9, 16 * 25)],
                false,
                3,
                8,
                1,
            ),
            Prim::Line((0, 16 * 20), (9, 16 * 5), 3, 8, 1),
            Prim::Text((0, 16 * 40), 8, 0, 3, 8, "A".into()),
        ]);
        assert_eq!(rows_of_primitive(&l, RECTS, 0), Some((9, 31)));
        // r = (96 + 8) >> 4 = 6.
        assert_eq!(rows_of_primitive(&l, CIRCLES, 0), Some((43, 57)));
        assert_eq!(rows_of_primitive(&l, POLYLINES, 0), Some((7, 43)));
        assert_eq!(rows_of_primitive(&l, LINES, 0), Some((3, 22)));
        // depth = 7 * 8 * 16 / 6 = 149 sixteenths; (640 + 149) >> 4 = 49.
        assert_eq!(rows_of_primitive(&l, 4, 0), Some((38, 51)));
        // A row that is not there has no rows.
        assert_eq!(rows_of_primitive(&l, RECTS, 1), None);
        assert_eq!(rows_of_primitive(&l, 4, 1), None);
        // The circle's radius is rounded to the nearest row: 87 sixteenths is 5 rows, 88 is 6.
        for (r, rows) in [(87, 5), (88, 6), (7, 0), (8, 1)] {
            let l = build(&[Prim::Circle((0, 16 * 50), r, 3, 8)]);
            assert_eq!(
                rows_of_primitive(&l, CIRCLES, 0),
                Some((49 - rows, 51 + rows)),
                "r {r}"
            );
        }
    }

    // REQ: OA-DSP-142
    #[test]
    fn a_span_is_packed_clipped_to_the_frame_and_none_when_empty() {
        assert_eq!(pack_span(None, 20), NO_ROWS);
        assert_eq!(pack_span(Some((3, 9)), 20), 3 + (9 << 16));
        assert_eq!(unpack_span(3 + (9 << 16)), Some((3, 9)));
        // Clipped to the frame: rows 0 to height - 1.
        assert_eq!(pack_span(Some((-5, 100)), 20), 19 << 16);
        assert_eq!(pack_span(Some((0, 19)), 20), 19 << 16);
        assert_eq!(pack_span(Some((19, 19)), 20), 19 + (19 << 16));
        assert_eq!(pack_span(Some((7, 7)), 20), 7 + (7 << 16));
        // Wholly above, wholly below, and reversed.
        assert_eq!(pack_span(Some((-9, -1)), 20), NO_ROWS);
        assert_eq!(pack_span(Some((20, 40)), 20), NO_ROWS);
        assert_eq!(pack_span(Some((10, 4)), 20), NO_ROWS);
        // Rows that do not fit 16 bits are not held.
        assert_eq!(pack_span(Some((0, 70_000)), 80_000), NO_ROWS);
        assert_eq!(pack_span(Some((70_000, 70_001)), 80_000), NO_ROWS);
        assert_eq!(unpack_span(NO_ROWS), None);
        assert_eq!(unpack_span(0), Some((0, 0)));
        assert_eq!(unpack_span(5 + (4 << 16)), None);
        let mut band = None;
        widen(&mut band, NO_ROWS);
        assert_eq!(band, None);
        widen(&mut band, pack_span(Some((10, 12)), 99));
        assert_eq!(band, Some((10, 12)));
        widen(&mut band, pack_span(Some((20, 25)), 99));
        assert_eq!(band, Some((10, 25)));
        widen(&mut band, pack_span(Some((2, 11)), 99));
        assert_eq!(band, Some((2, 25)));
    }

    // REQ: OA-DSP-142
    #[test]
    fn a_row_is_hashed_by_its_own_kind_with_its_own_seed() {
        let l = build(&[
            Prim::Rect((0, 0), (160, 160), 3, 8),
            Prim::Circle((0, 0), 80, 3, 8),
            Prim::Poly(vec![(0, 0), (80, 80)], false, 3, 8, 1),
            Prim::Line((0, 0), (80, 80), 3, 8, 1),
            Prim::Text((0, 0), 8, 0, 3, 8, "A".into()),
        ]);
        let seed = |t: u64| (t + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        assert_eq!(row_hash(&l, RECTS, 0), hash_rect(&l, 0, seed(0)));
        assert_eq!(row_hash(&l, CIRCLES, 0), hash_circle(&l, 0, seed(1)));
        assert_eq!(row_hash(&l, POLYLINES, 0), hash_polyline(&l, 0, seed(2)));
        assert_eq!(row_hash(&l, LINES, 0), hash_line(&l, 0, seed(3)));
        assert_eq!(row_hash(&l, 4, 0), hash_text(&l, 0, seed(4)));
        // Five kinds, five different hashes.
        let all: Vec<u64> = (0..TABLES).map(|t| row_hash(&l, t, 0)).collect();
        for (i, a) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|b| a != b));
        }
    }

    fn fresh(h: u32) -> (FrameSpec, Incremental) {
        let spec = FrameSpec {
            width: 40,
            height: h,
            stride: 160,
        };
        (spec, incremental_new(&caps(), &spec).unwrap())
    }

    // Derivation: the first list is all new, so the band is the union of its rows and a static
    // layer (below STATIC_LAYERS = 6) shows. The same list again changes nothing. A text at 10 px
    // holds rows 8 to 21 (size 8: 149 sixteenths deep is 9 rows, margins 2), one at 40 rows
    // 38 to 51.
    // REQ: OA-DSP-142
    #[test]
    fn the_changes_of_a_list_are_the_rows_of_what_was_added_removed_or_changed() {
        let (_, mut inc) = fresh(100);
        let at = |y: i32, layer: u8| text_prim(y, layer);
        let a = build(&[at(10, 8), at(40, 8)]);
        let c = diff_and_record(&a, &mut inc, 100);
        assert_eq!(
            (c.band, c.static_layer, c.too_big),
            (Some((8, 51)), false, false)
        );
        assert_eq!(inc.len[4], 2);
        let c = diff_and_record(&a, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (None, false));
        // One text moves: its old rows and its new rows.
        let b = build(&[at(10, 8), at(60, 8)]);
        let c = diff_and_record(&b, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((38, 71)), false));
        // Only its layer changes, from the lowest dynamic layer to the highest static one.
        let b2 = build(&[at(10, 8), at(60, STATIC_LAYERS - 1)]);
        let c = diff_and_record(&b2, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((58, 71)), true));
        // And back: the old layer was static, so it shows.
        let c = diff_and_record(&b, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((58, 71)), true));
        // The old layer is the first dynamic one: not static, new or old.
        let d = build(&[at(10, 8), at(60, STATIC_LAYERS)]);
        diff_and_record(&d, &mut inc, 100);
        let e = build(&[at(10, 8), at(60, STATIC_LAYERS + 1)]);
        let c = diff_and_record(&e, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((58, 71)), false));
        // A row appended has no old rows to add: only its own.
        let f = build(&[at(10, 8), at(60, STATIC_LAYERS + 1), at(80, 9)]);
        let c = diff_and_record(&f, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((78, 91)), false));
        assert_eq!(inc.len[4], 3);
        // A row removed leaves its old rows to draw over: a dynamic one, then a static one.
        let g = build(&[at(10, 8), at(60, STATIC_LAYERS + 1)]);
        let c = diff_and_record(&g, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((78, 91)), false));
        assert_eq!(inc.len[4], 2);
        let h = build(&[at(10, 8), at(60, STATIC_LAYERS - 1)]);
        diff_and_record(&h, &mut inc, 100);
        let i = build(&[at(10, 8)]);
        let c = diff_and_record(&i, &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((58, 71)), true));
        // A removed row on the lowest dynamic layer is not a static one; and when it comes back
        // it is a row added, though the state still holds what it was (the same hash, layer and
        // rows): its rows are drawn.
        let (_, mut inc) = fresh(100);
        diff_and_record(&build(&[at(10, 8), at(60, STATIC_LAYERS)]), &mut inc, 100);
        let c = diff_and_record(&build(&[at(10, 8)]), &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((58, 71)), false));
        let c = diff_and_record(&build(&[at(10, 8), at(60, STATIC_LAYERS)]), &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((58, 71)), false));
        // The first list's static layer shows on its own: the highest static layer, then the
        // lowest dynamic one.
        let (_, mut inc) = fresh(100);
        let c = diff_and_record(&build(&[at(10, STATIC_LAYERS - 1)]), &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((8, 21)), true));
        let (_, mut inc) = fresh(100);
        let c = diff_and_record(&build(&[at(10, STATIC_LAYERS)]), &mut inc, 100);
        assert_eq!((c.band, c.static_layer), (Some((8, 21)), false));
        // The rows are clipped to the frame it was asked about.
        let (_, mut inc) = fresh(100);
        let c = diff_and_record(&build(&[at(95, 8)]), &mut inc, 100);
        assert_eq!(c.band, Some((93, 99)));
    }

    // REQ: OA-DSP-142
    #[test]
    fn a_list_the_state_cannot_hold_is_too_big_and_one_that_fits_exactly_is_not() {
        let spec = FrameSpec {
            width: 20,
            height: 40,
            stride: 80,
        };
        let small = ListCaps {
            texts: 2,
            text_bytes: 100,
            ..caps()
        };
        let mut inc = incremental_new(&small, &spec).unwrap();
        let two = build(&[text_prim(5, 8), text_prim(20, 8)]);
        let c = diff_and_record(&two, &mut inc, 40);
        assert!(!c.too_big);
        assert_eq!(inc.len[4], 2);
        let three = build(&[text_prim(5, 8), text_prim(20, 8), text_prim(30, 8)]);
        let c = diff_and_record(&three, &mut inc, 40);
        assert!(c.too_big);
        // The table it could not hold is left as it was.
        assert_eq!(inc.len[4], 2);
    }

    // Derivation: a table whose layer column is not as long as its rows is not the list the state
    // can record, so it is too big and nothing of the table is recorded.
    // REQ: OA-DSP-142
    #[test]
    fn a_table_whose_layer_column_is_short_is_too_big() {
        let (_, mut inc) = fresh(100);
        let mut l = build(&[text_prim(10, 8), text_prim(40, 8)]);
        l.texts.layer.pop();
        let c = diff_and_record(&l, &mut inc, 100);
        assert!(c.too_big);
        assert_eq!(c.band, None);
        assert_eq!(inc.len[4], 0);
    }

    // REQ: OA-DSP-142
    #[test]
    fn the_state_has_room_for_a_saved_digest_state_every_sixteen_rows_and_two_more() {
        for (h, rows) in [
            (1u32, 2usize),
            (15, 2),
            (16, 3),
            (17, 3),
            (100, 8),
            (2160, 137),
        ] {
            let spec = FrameSpec {
                width: 4,
                height: h,
                stride: 16,
            };
            let inc = incremental_new(&caps(), &spec).unwrap();
            assert_eq!(inc.marks_rows, rows, "height {h}");
            assert!(inc.marks.capacity() >= rows);
        }
    }

    fn noise(spec: &FrameSpec, seed: u64) -> Vec<u8> {
        let mut s = seed;
        (0..frame_len(spec))
            .map(|_| xorshift(&mut s) as u8)
            .collect()
    }

    // Derivation: a digest starts at the saved state of the last 16-row mark at or above the first
    // row changed, but never past the last state held. With 100 rows there are marks 0 to 6 (rows 0,
    // 16, ... 96); a change at row 0 to 15 starts at 0, 16 to 31 at 16, and 96 and below at 96.
    // Each saved state continues to the whole frame's digest; the states are those of the rows
    // before 16 k.
    // REQ: OA-DSP-142
    #[test]
    fn a_digest_starts_at_the_mark_above_the_first_changed_row_and_saves_a_state_each_sixteen_rows()
    {
        let spec = FrameSpec {
            width: 6,
            height: 100,
            stride: 24 + 8,
        };
        let buf = noise(&spec, 5);
        let whole = frame_digest(&spec, &buf).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        assert_eq!(
            frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap(),
            whole
        );
        assert_eq!(inc.hashed_rows, 100);
        assert_eq!(inc.marks.len(), 7);
        assert!(inc.marks_valid);
        assert_eq!(inc.dirty_from, 100);
        let rows_from = |k: usize| {
            let mut h = inc.marks[k].clone();
            for row in buf.chunks_exact(32).take(100).skip(16 * k) {
                h.update(&row[..24]).unwrap();
            }
            h.finalize()
        };
        for k in 0..7 {
            assert_eq!(rows_from(k), whole, "mark {k}");
        }
        for (dirty, mark) in [
            (0usize, 0usize),
            (15, 0),
            (16, 1),
            (17, 1),
            (31, 1),
            (32, 2),
            (95, 5),
            (96, 6),
            (99, 6),
            (100, 6),
            (5000, 6),
        ] {
            inc.dirty_from = dirty;
            let d = frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
            assert_eq!(d, whole);
            assert_eq!(inc.hashed_rows, 100 - 16 * mark, "dirty {dirty}");
            assert_eq!(inc.marks.len(), 7, "dirty {dirty}");
            assert!(inc.marks_valid);
        }
        // Not valid, a frame of another size, or no saved states: from the top.
        inc.marks_valid = false;
        inc.dirty_from = 96;
        frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
        assert_eq!(inc.hashed_rows, 100);
        assert_eq!(inc.marks.len(), 7);
        let other = FrameSpec {
            width: 6,
            height: 100,
            stride: 24,
        };
        let tight = noise(&other, 6);
        inc.dirty_from = 96;
        let d = frame_digest_incremental(&other, &tight, &mut inc, Sha256::new()).unwrap();
        assert_eq!(d, frame_digest(&other, &tight).unwrap());
        assert_eq!(inc.hashed_rows, 100);
        inc.marks.clear();
        inc.marks_valid = true;
        inc.dirty_from = 96;
        let d = frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
        assert_eq!(d, whole);
        assert_eq!(inc.hashed_rows, 100);
        assert_eq!(inc.marks.len(), 7);
        // A frame of exactly one mark's rows has one state, and 17 rows have two.
        for (h, n) in [(1u32, 1usize), (16, 1), (17, 2), (33, 3)] {
            let spec = FrameSpec {
                width: 3,
                height: h,
                stride: 12,
            };
            let buf = noise(&spec, 9);
            let mut inc = incremental_new(&caps(), &spec).unwrap();
            frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
            assert_eq!(inc.marks.len(), n, "height {h}");
            assert!(inc.marks_valid);
        }
    }

    // REQ: OA-DSP-142
    #[test]
    fn the_hits_of_a_band_are_the_dynamic_primitives_that_reach_it_and_no_others() {
        let spec = FrameSpec {
            width: 64,
            height: 100,
            stride: 256,
        };
        let key = key(spec);
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        let mut buf = vec![PAD; frame_len(&spec)];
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
        // Rows 8-21 and 38-51 and 78-91 (dynamic), and one static text at rows 58-71.
        let mk = |mid: &str| {
            build(&[
                text_prim(10, 8),
                text_prim(40, 8),
                text_prim(80, 8),
                Prim::Text((16, 16 * 60), 8, 0, 3, 0, "S".into()),
                Prim::Text((16, 16 * 20), 8, 0, 4, 9, mid.into()),
            ])
        };
        assert_eq!(
            draw(&mk("A"), &mut buf, &mut scratch, &mut cache, &mut inc),
            Drawn::Whole
        );
        // The last text changes: it reaches rows 18 to 31, so the first (8-21) and nothing else
        // below 31 is hit with it.
        let drawn = draw(&mk("B"), &mut buf, &mut scratch, &mut cache, &mut inc);
        assert_eq!(drawn, Drawn::Rows { lo: 18, hi: 31 });
        assert_eq!(inc.hits[4], vec![0, 4]);
        for t in 0..4 {
            assert!(inc.hits[t].is_empty());
        }
        assert_eq!(incremental_counts(&inc), (1, 1));
        let mut whole = vec![PAD; frame_len(&spec)];
        rasterize(&mk("B"), &spec, &mut whole).unwrap();
        assert_eq!(buf, whole);
    }

    // Derivation: a frame taller than 65,534 rows cannot hold its rows in 16 bits, so every redraw
    // of it is whole; 65,534 is the tallest that is drawn by bands. A frame of another size than
    // the state's is drawn whole and counted.
    // REQ: OA-DSP-142
    #[test]
    fn a_frame_the_state_cannot_follow_is_drawn_whole_each_time_and_counted() {
        for (height, bands, wholes) in [(65_534u32, 1u64, 1u64), (65_535, 0, 2)] {
            let spec = FrameSpec {
                width: 1,
                height,
                stride: 4,
            };
            let key = key(spec);
            let caps = ListCaps {
                texts: 4,
                text_bytes: 40,
                lines: 1,
                rects: 1,
                circles: 1,
                polylines: 1,
                poly_vertices: 4,
            };
            let b = brightness_new(100).unwrap();
            let mut scratch = raster_scratch_new(&caps).unwrap();
            let mut cache = static_cache_new(&spec).unwrap();
            let mut inc = incremental_new(&caps, &spec).unwrap();
            let mut buf = vec![PAD; frame_len(&spec)];
            let mut drawn = Vec::new();
            for word in ["A", "B"] {
                let l = build_with(&caps, &[Prim::Text((0, 16 * 20), 8, 0, 4, 9, word.into())]);
                drawn.push(
                    rasterize_incremental(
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
                    .unwrap(),
                );
            }
            assert_eq!(
                incremental_counts(&inc),
                (bands, wholes),
                "height {height}: {drawn:?}"
            );
        }
        // A spec the state was not made for.
        let spec = FrameSpec {
            width: 8,
            height: 30,
            stride: 32,
        };
        let wide = FrameSpec {
            width: 12,
            height: 30,
            stride: 48,
        };
        let b = brightness_new(100).unwrap();
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        let l = build(&[text_prim(5, 9)]);
        let mut cache = static_cache_new(&wide).unwrap();
        let key = key(wide);
        let mut buf = vec![PAD; frame_len(&wide)];
        for _ in 0..2 {
            let d = rasterize_incremental(
                &l,
                &wide,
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
            assert_eq!(d, Drawn::Whole);
        }
        assert_eq!(incremental_counts(&inc), (0, 2));
        let mut whole = vec![PAD; frame_len(&wide)];
        rasterize(&l, &wide, &mut whole).unwrap();
        assert_eq!(buf, whole);
    }

    fn build_with(caps: &ListCaps, model: &[Prim]) -> DisplayList {
        let mut l = list_new(*caps).unwrap();
        list_clear(&mut l);
        for p in model {
            push(&mut l, p);
        }
        l
    }

    // REQ: OA-DSP-142
    #[test]
    fn the_background_is_lent_only_for_its_own_key_and_frame_length() {
        use crate::core::raster_cache::background_rows;
        let spec = FrameSpec {
            width: 16,
            height: 12,
            stride: 64,
        };
        let key = key(spec);
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let l = build(&[Prim::Rect((0, 0), (160, 160), 3, 0)]);
        let mut buf = vec![0u8; frame_len(&spec)];
        rasterize_cached(&l, &spec, &mut buf, &mut scratch, &mut cache, &key).unwrap();
        let len = frame_len(&spec);
        assert_eq!(
            background_rows(&cache, &key, len).map(<[u8]>::len),
            Some(len)
        );
        assert!(background_rows(&cache, &key, len + 1).is_none());
        assert!(background_rows(&cache, &key, len - 1).is_none());
        let mut other = key.clone();
        other.model = [8; 32];
        assert!(background_rows(&cache, &other, len).is_none());
        assert!(background_rows(&cache, &other, len + 1).is_none());
    }

    // A frame held for its digest is hashed as it was when held, however the buffer is redrawn
    // after: bands above and below the saved rows, bands that join them, a band too wide to
    // save, and a whole draw; two frames are held at once, and a frame no redraw touched is the
    // buffer itself.
    // REQ: OA-DSP-142
    #[test]
    fn a_frame_held_for_its_digest_is_hashed_as_it_was_whatever_is_drawn_after() {
        let mut held_total = 0;
        let mut after_bands = 0;
        for (i, (w, h, extra, dim)) in [
            (61u32, 47u32, 0u32, 100u8),
            (96, 300, 5, 100),
            (96, 300, 0, 80),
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
            let mut s = 0xC0FF_EE00_u64 ^ i as u64;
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
            // Nothing is held until holding is made ready.
            assert!(!incremental_hold(&mut inc, Sha256::new()));
            incremental_hold_enable(&mut inc).unwrap();
            let mut buf = vec![PAD; frame_len(&spec)];
            let mut expected: Vec<Digest> = Vec::new();
            let mut out = std::array::from_fn(|_| None);
            for step in 0..200 {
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
                        after_bands += u64::from(!expected.is_empty());
                        apply_brightness_rows(&spec, &mut buf, b, lo as usize, hi as usize)
                            .unwrap();
                    }
                    Drawn::Rows { .. } => {}
                }
                let take = |inc: &mut Incremental,
                            buf: &[u8],
                            out: &mut [Option<Result<Digest, RenderError>>; HELD_MAX],
                            expected: &mut Vec<Digest>| {
                    incremental_take(inc, &spec, buf, out);
                    for (got, want) in out.iter().zip(expected.iter()) {
                        assert_eq!(got.as_ref().unwrap().as_ref().unwrap(), want, "step {step}");
                    }
                    assert_eq!(out.iter().flatten().count(), expected.len());
                    assert_eq!(incremental_held(inc), 0);
                    expected.clear();
                };
                match xorshift(&mut s) % 6 {
                    0..=2 => {
                        if incremental_held(&inc) == HELD_MAX {
                            take(&mut inc, &buf, &mut out, &mut expected);
                        }
                        // The frame as it is now, hashed whole, is what the digest must give.
                        expected.push(frame_digest(&spec, &buf).unwrap());
                        assert!(incremental_hold(&mut inc, Sha256::new()));
                        held_total += 1;
                    }
                    3 => take(&mut inc, &buf, &mut out, &mut expected),
                    _ => {
                        // A digest taken at once comes after the held ones are settled.
                        take(&mut inc, &buf, &mut out, &mut expected);
                        let d =
                            frame_digest_incremental(&spec, &buf, &mut inc, Sha256::new()).unwrap();
                        assert_eq!(d, frame_digest(&spec, &buf).unwrap(), "step {step}");
                    }
                }
            }
            take_all(&mut inc, &spec, &buf, &mut out, &expected);
        }
        assert!(
            held_total > 300 && after_bands > 150,
            "{held_total} {after_bands}"
        );
    }

    fn take_all(
        inc: &mut Incremental,
        spec: &FrameSpec,
        buf: &[u8],
        out: &mut [Option<Result<Digest, RenderError>>; HELD_MAX],
        expected: &[Digest],
    ) {
        incremental_take(inc, spec, buf, out);
        for (got, want) in out.iter().zip(expected) {
            assert_eq!(got.as_ref().unwrap().as_ref().unwrap(), want);
        }
    }

    // A failure to hash a held frame is the error the caller gets, in the place of that frame's
    // digest, and nothing stays held.
    // REQ: OA-DSP-142
    #[test]
    fn a_held_frame_that_cannot_be_hashed_gives_its_error_in_its_place() {
        let (spec, _, _) = fixed_world();
        let buf = vec![PAD; frame_len(&spec)];
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        incremental_hold_enable(&mut inc).unwrap();
        assert!(incremental_hold(&mut inc, Sha256::new()));
        assert!(incremental_hold(&mut inc, Sha256::new()));
        // Only HELD_MAX frames are held; a third is left to the caller.
        assert!(!incremental_hold(&mut inc, Sha256::new()));
        incremental_fail_held(&mut inc, true);
        let mut out = std::array::from_fn(|_| None);
        incremental_take(&mut inc, &spec, &buf, &mut out);
        assert!(out
            .iter()
            .all(|d| matches!(d, Some(Err(RenderError::Hash)))));
        assert_eq!(incremental_held(&inc), 0);
        incremental_fail_held(&mut inc, false);
        assert!(incremental_hold(&mut inc, Sha256::new()));
        incremental_take(&mut inc, &spec, &buf, &mut out);
        assert_eq!(
            out[0].as_ref().unwrap().as_ref().unwrap(),
            &frame_digest(&spec, &buf).unwrap()
        );
        assert!(out[1].is_none());
    }

    fn held_world(h: u32) -> (FrameSpec, Incremental, Vec<u8>) {
        let spec = FrameSpec {
            width: 5,
            height: h,
            stride: 24,
        };
        let buf = noise(&spec, 77);
        let inc = incremental_new(&caps(), &spec).unwrap();
        (spec, inc, buf)
    }

    // Derivation: a held frame may save an eighth of the frame's rows (at least one); 7 and 8 rows
    // take 1, 16 take 2, 2,160 take 270; room for that many rows of the stride is made for each of
    // the HELD_MAX frames once, and nothing is held before it.
    // REQ: OA-DSP-142
    #[test]
    fn room_for_held_frames_is_made_once_and_holds_two_frames_and_no_more() {
        for (h, rows) in [
            (7u32, 1usize),
            (8, 1),
            (15, 1),
            (16, 2),
            (80, 10),
            (2160, 270),
        ] {
            let (_, mut inc, _) = held_world(h);
            assert_eq!(inc.held_rows, 0);
            assert!(!incremental_hold(&mut inc, Sha256::new()));
            incremental_hold_enable(&mut inc).unwrap();
            assert_eq!(inc.held_rows, rows, "height {h}");
            assert_eq!(inc.held.len(), HELD_MAX);
            assert!(inc.held.iter().all(|f| f.saved.capacity() >= rows * 24));
            assert!(incremental_hold(&mut inc, Sha256::new()));
            // Making room again changes nothing.
            incremental_hold_enable(&mut inc).unwrap();
            assert_eq!((inc.held_rows, incremental_held(&inc)), (rows, 1));
            assert!(incremental_hold(&mut inc, Sha256::new()));
            assert!(!incremental_hold(&mut inc, Sha256::new()));
            assert_eq!(incremental_held(&inc), HELD_MAX);
        }
    }

    // Derivation: a frame 80 rows tall saves at most 10 rows. A redraw of rows 20 to 29 is exactly
    // 10 and saves them; rows 25 to 32 would make the union 20 to 32, 13 rows, and the frame is
    // hashed then. Rows joined from below and above come from the buffer as it stands, the rows
    // between two bands included, and the rows the first band saved stay as they were.
    // REQ: OA-DSP-142
    #[test]
    fn a_held_frame_saves_the_rows_a_redraw_will_overwrite_up_to_its_room_and_hashes_beyond() {
        let (spec, mut inc, buf) = held_world(80);
        incremental_hold_enable(&mut inc).unwrap();
        let row = |b: &[u8], y: usize| b[y * 24..(y + 1) * 24].to_vec();
        let rows =
            |b: &[u8], a: usize, z: usize| (a..=z).flat_map(|y| row(b, y)).collect::<Vec<u8>>();
        let whole = frame_digest(&spec, &buf).unwrap();
        assert!(incremental_hold(&mut inc, Sha256::new()));
        held_before_rows(&mut inc, &spec, &buf, 20, 29);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (20, 10));
        assert!(inc.held[0].done.is_none());
        assert_eq!(inc.held[0].saved, rows(&buf, 20, 29));
        // The same rows again, and rows inside: nothing more to save.
        held_before_rows(&mut inc, &spec, &buf, 22, 24);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (20, 10));
        // One more row than the room.
        held_before_rows(&mut inc, &spec, &buf, 25, 32);
        assert!(inc.held[0].done.is_some());
        assert_eq!(inc.held[0].rows, 0);
        assert!(inc.held[0].saved.is_empty());
        let mut out = std::array::from_fn(|_| None);
        incremental_take(&mut inc, &spec, &buf, &mut out);
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &whole);
        // Joining from below, from above, and across a gap, with the buffer changed between.
        let mut cur = buf.clone();
        assert!(incremental_hold(&mut inc, Sha256::new()));
        held_before_rows(&mut inc, &spec, &cur, 40, 41);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (40, 2));
        assert_eq!(inc.held[0].saved, rows(&buf, 40, 41));
        // The band is drawn; the rows of the frame as it was stay saved.
        for y in 40..=41 {
            cur[y * 24..(y + 1) * 24].fill(0x11);
        }
        held_before_rows(&mut inc, &spec, &cur, 46, 47);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (40, 8));
        assert_eq!(inc.held[0].saved, rows(&buf, 40, 47));
        held_before_rows(&mut inc, &spec, &cur, 38, 38);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (38, 10));
        assert_eq!(inc.held[0].saved, rows(&buf, 38, 47));
        held_before_rows(&mut inc, &spec, &cur, 30, 30);
        assert!(inc.held[0].done.is_some());
        assert_eq!(inc.held[0].rows, 0);
        incremental_take(&mut inc, &spec, &cur, &mut out);
        // The frame was hashed with its saved rows, not the buffer's changed ones.
        let mut want = buf.clone();
        want[..].copy_from_slice(&buf);
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &whole);
        // Joined but not over the room: the frame is the buffer with the saved rows put back.
        assert!(incremental_hold(&mut inc, Sha256::new()));
        let mut cur = buf.clone();
        held_before_rows(&mut inc, &spec, &cur, 40, 41);
        cur[40 * 24..42 * 24].fill(0x22);
        held_before_rows(&mut inc, &spec, &cur, 36, 38);
        cur[36 * 24..39 * 24].fill(0x33);
        held_before_rows(&mut inc, &spec, &cur, 44, 45);
        cur[44 * 24..46 * 24].fill(0x44);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (36, 10));
        incremental_take(&mut inc, &spec, &cur, &mut out);
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &whole);
        // A band that starts on the row after the saved rows joins them, one row at a time.
        assert!(incremental_hold(&mut inc, Sha256::new()));
        let mut cur = buf.clone();
        held_before_rows(&mut inc, &spec, &cur, 40, 41);
        cur[40 * 24..42 * 24].fill(0x55);
        held_before_rows(&mut inc, &spec, &cur, 42, 42);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (40, 3));
        assert_eq!(inc.held[0].saved, rows(&buf, 40, 42));
        held_before_rows(&mut inc, &spec, &cur, 39, 39);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (39, 4));
        assert_eq!(inc.held[0].saved, rows(&buf, 39, 42));
        cur[39 * 24..40 * 24].fill(0x66);
        cur[42 * 24..43 * 24].fill(0x66);
        incremental_take(&mut inc, &spec, &cur, &mut out);
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &whole);
        // The room is exact: height / 8 = 10 rows are saved, an 11th row, above or below, hashes.
        for (first, then) in [
            ((40, 49), (50, 50)),
            ((41, 50), (40, 40)),
            ((40, 49), (45, 49)),
        ] {
            assert!(incremental_hold(&mut inc, Sha256::new()));
            held_before_rows(&mut inc, &spec, &buf, first.0, first.1);
            assert_eq!(
                inc.held[0].rows, 10,
                "{first:?} fills the room and is saved"
            );
            assert!(inc.held[0].done.is_none());
            held_before_rows(&mut inc, &spec, &buf, then.0, then.1);
            let over = then.0 < first.0 || then.1 > first.1;
            assert_eq!(inc.held[0].done.is_some(), over, "{first:?} then {then:?}");
            assert_eq!(inc.held[0].rows, if over { 0 } else { 10 });
            incremental_take(&mut inc, &spec, &buf, &mut out);
            assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &whole);
        }
        // A frame already hashed is left alone by later redraws.
        assert!(incremental_hold(&mut inc, Sha256::new()));
        incremental_resolve_held(&mut inc, &spec, &buf);
        assert!(inc.held[0].done.is_some());
        held_before_rows(&mut inc, &spec, &cur, 1, 2);
        assert_eq!(inc.held[0].rows, 0);
        incremental_take(&mut inc, &spec, &cur, &mut out);
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &whole);
    }

    // REQ: OA-DSP-142
    #[test]
    fn what_is_taken_is_what_was_held_in_the_order_held_and_nothing_is_held_after() {
        let (spec, mut inc, buf) = held_world(48);
        incremental_hold_enable(&mut inc).unwrap();
        let mut out = std::array::from_fn(|_| None);
        // Nothing held: nothing taken.
        incremental_take(&mut inc, &spec, &buf, &mut out);
        assert!(out.iter().all(Option::is_none));
        // The hasher a frame is held with starts its digest.
        let mut first = Sha256::new();
        first.update(b"x").unwrap();
        assert!(incremental_hold(&mut inc, first.clone()));
        // A stale result of an earlier take in the slots is cleared.
        out[0] = Some(Err(RenderError::Hash));
        out[1] = Some(Err(RenderError::Hash));
        incremental_take(&mut inc, &spec, &buf, &mut out);
        let mut want = first;
        for row in buf.chunks_exact(24).take(48) {
            want.update(&row[..20]).unwrap();
        }
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &want.finalize());
        assert!(out[1].is_none());
        assert_eq!(incremental_held(&inc), 0);
        // (The saved states belong to one starting hasher, so the next frames use a new state.)
        let mut inc = incremental_new(&caps(), &spec).unwrap();
        incremental_hold_enable(&mut inc).unwrap();
        assert!(incremental_hold(&mut inc, Sha256::new()));
        assert!(incremental_hold(&mut inc, Sha256::new()));
        incremental_take(&mut inc, &spec, &buf, &mut out);
        let plain = frame_digest(&spec, &buf).unwrap();
        assert_eq!(out[0].as_ref().unwrap().as_ref().unwrap(), &plain);
        assert_eq!(out[1].as_ref().unwrap().as_ref().unwrap(), &plain);
        // Taken once: a second take has nothing. One held frame leaves the second slot empty.
        incremental_take(&mut inc, &spec, &buf, &mut out);
        assert!(out.iter().all(Option::is_none));
        assert!(incremental_hold(&mut inc, Sha256::new()));
        incremental_take(&mut inc, &spec, &buf, &mut out);
        assert!(out[0].is_some() && out[1].is_none());
        // A frame nothing was redrawn after is hashed from the saved states, from the mark of the
        // first row changed since the last digest.
        let mut inc2 = incremental_new(&caps(), &spec).unwrap();
        incremental_hold_enable(&mut inc2).unwrap();
        frame_digest_incremental(&spec, &buf, &mut inc2, Sha256::new()).unwrap();
        inc2.dirty_from = 40;
        assert!(incremental_hold(&mut inc2, Sha256::new()));
        assert!(incremental_hold(&mut inc2, Sha256::new()));
        incremental_take(&mut inc2, &spec, &buf, &mut out);
        assert_eq!(inc2.hashed_rows, 48 - 32);
        assert_eq!(out[0], out[1]);
        // Frames that were overwritten are hashed whole from their saved rows.
        incremental_resolve_held(&mut inc2, &spec, &buf);
        assert!(inc2.held.iter().all(|f| f.done.is_none()));
    }

    // A whole draw, or a redraw the state cannot follow, takes the digest of a held frame before it
    // writes the buffer.
    // REQ: OA-DSP-142
    #[test]
    fn a_whole_draw_hashes_the_held_frames_before_it_writes_the_buffer() {
        let spec = FrameSpec {
            width: 40,
            height: 60,
            stride: 160,
        };
        let key = key(spec);
        let b = brightness_new(100).unwrap();
        let small = ListCaps {
            texts: 2,
            text_bytes: 100,
            ..caps()
        };
        // 1 the first draw (invalid state), 2 a static layer changed, 3 the list too big for the
        // state, 4 a frame of another size.
        let lists = [
            build_with(&small, &[text_prim(10, 8)]),
            build_with(&small, &[text_prim(10, 8), text_prim(30, 2)]),
            build_with(&small, &[text_prim(10, 8), text_prim(30, 8)]),
            build_with(
                &caps(),
                &[text_prim(10, 8), text_prim(30, 8), text_prim(45, 8)],
            ),
        ];
        let mut scratch = raster_scratch_new(&caps()).unwrap();
        let mut cache = static_cache_new(&spec).unwrap();
        let mut inc = incremental_new(&small, &spec).unwrap();
        incremental_hold_enable(&mut inc).unwrap();
        let mut buf = vec![PAD; frame_len(&spec)];
        let mut out = std::array::from_fn(|_| None);
        for (i, l) in lists.iter().enumerate() {
            let before = buf.clone();
            assert!(incremental_hold(&mut inc, Sha256::new()));
            let drawn = rasterize_incremental(
                l,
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
            assert_eq!(drawn, Drawn::Whole, "draw {i}");
            incremental_take(&mut inc, &spec, &buf, &mut out);
            assert_eq!(
                out[0].as_ref().unwrap().as_ref().unwrap(),
                &frame_digest(&spec, &before).unwrap(),
                "draw {i}"
            );
        }
        // The same for a frame of another size than the state's.
        let wide = FrameSpec {
            width: 50,
            height: 60,
            stride: 200,
        };
        let mut cache = static_cache_new(&wide).unwrap();
        let key = self::key(wide);
        let mut buf = noise(&wide, 3);
        let before = buf.clone();
        let mut inc = incremental_new(&small, &spec).unwrap();
        incremental_hold_enable(&mut inc).unwrap();
        // The held frame is of the state's spec, but the buffer is the wide one: it is hashed as
        // the buffer, row by row, before the draw.
        assert!(incremental_hold(&mut inc, Sha256::new()));
        rasterize_incremental(
            &lists[0],
            &wide,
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
        assert!(inc.held[0].done.is_some());
        let _ = before;
    }

    // Derivation: rows past the end of the buffer cannot be saved: the saved rows stay zero and
    // the span is still recorded, so a digest of the held frame reads the buffer for them.
    // REQ: OA-DSP-142
    #[test]
    fn rows_past_the_end_of_the_buffer_are_not_copied_into_a_held_frame() {
        let (spec, mut inc, buf) = held_world(80);
        incremental_hold_enable(&mut inc).unwrap();
        assert!(incremental_hold(&mut inc, Sha256::new()));
        held_before_rows(&mut inc, &spec, &buf[..24 * 25], 20, 29);
        assert_eq!((inc.held[0].top, inc.held[0].rows), (20, 10));
        assert_eq!(inc.held[0].saved, vec![0u8; 10 * 24]);
    }
}
