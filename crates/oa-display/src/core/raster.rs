//! The software rasterizer (**core**, B1): draws a [`DisplayList`] into a caller-owned XRGB8888
//! pixel buffer, the format of a KMS dumb buffer (four bytes per pixel, blue first, the fourth
//! byte unused and written as zero). It allocates nothing, uses no floating point, and gives the
//! same bytes on every machine.
//!
//! Lines are exact integer midpoint (Bresenham) lines: one pixel wide, no anti-aliasing. Reason:
//! every pixel on screen is then a palette colour, never a blend that could read as a different
//! colour, and the result is a pure function of the endpoints. A line is clipped analytically: the
//! pixel at step `i` along the major axis is `n0 + sign * ((2 * |dn| * i + dm) / (2 * dm))`, so the
//! part inside the buffer is found by binary search on that closed form and drawn with the
//! standard incremental error term started at the right remainder. The pixels drawn are exactly
//! the pixels of the unclipped line that fall inside the buffer, however far outside the
//! endpoints lie. A line is drawn the same whichever way its endpoints are given.
//!
//! Bounds (E3): every pixel write goes through [`put`], which checks the position against the
//! frame and the buffer length. The clip makes that check always true for lines; it stays as the
//! last defence. All arithmetic is `i64` on coordinates saturated to 2^30 (1/16 pixel), so
//! nothing overflows.

use crate::core::font::{strokes_of, ADVANCE, CAP_HEIGHT, MAX_GLYPH_STROKES};
use crate::core::list::{
    DisplayList, MAX_LAYERS, MAX_LIST_ROWS, MAX_LIST_TEXT_BYTES, WIDTH_DASHED,
};
use crate::core::palette::{BACKGROUND, PALETTE, PALETTE_LEN};
use oa_sha256::core::sha256::{Digest, Sha256};
use std::cmp::Ordering;
use std::fmt;

/// Coordinate magnitude limit, 1/16 pixel.
const LIMIT: i64 = 1 << 30;

/// Maximum visible pixels accepted by display scene construction and software rendering.
/// The 64-megapixel profile preserves the supported 8192 by 8192 display size.
pub const MAX_DISPLAY_PIXELS: u64 = 1 << 26;
/// Fixed target-independent frame buffer profile limit (2^31-1 bytes). This stays within the
/// common safe-slice length domain on wasm32 and 64-bit hosts without a target-dependent branch.
pub const MAX_FRAME_BYTES: u64 = i32::MAX as u64;

/// Accepted display API profile: [`crate::MAX_DISPLAY_PIXELS`] pixels and at most 2^34
/// conservative work units per render. Work is capped separately from the 8192-square profile.
pub const MAX_RENDER_WORK: u128 = 1 << 34;

/// The geometry of a pixel buffer. `stride` is the length of a row in bytes (a KMS "pitch"),
/// at least `width * 4` and a multiple of four.
// A7.2: cold struct, size guard waived (one per buffer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSpec {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

/// Bytes a buffer of this geometry must hold.
pub fn frame_len(spec: &FrameSpec) -> usize {
    // Valid frame geometry is checked against this fixed bound before allocation; it fits the
    // supported native64 and wasm32 address spaces. Saturate invalid oversized requests to the
    // same fixed limit so the API never exposes a platform-width-dependent sentinel.
    usize::try_from(frame_len_bytes(spec).min(MAX_FRAME_BYTES)).unwrap_or(0)
}

/// Exact required frame bytes in the fixed-width geometry domain.
pub fn frame_len_bytes(spec: &FrameSpec) -> u64 {
    u64::from(spec.stride) * u64::from(spec.height)
}

/// Why a frame could not be drawn.
// A7.2: cold struct, size guard waived (errors are rare).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// Geometry or buffer unusable; the text says how.
    BadFrame(&'static str),
    /// The list overflowed while it was built and is incomplete.
    FaultedList,
    /// The list is inconsistent: a column length, span, colour or layer is wrong.
    BadList(&'static str),
    Hash,
    /// The frame/list combination exceeds the named raster work allowance; no pixels were written.
    WorkLimit {
        requested: u128,
        limit: u128,
    },
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::BadFrame(w) => write!(f, "bad frame: {w}"),
            RenderError::FaultedList => write!(f, "the display list overflowed; frame refused"),
            RenderError::BadList(w) => write!(f, "inconsistent display list: {w}"),
            RenderError::Hash => write!(f, "frame hash failed"),
            RenderError::WorkLimit { requested, limit } => write!(
                f,
                "render work {requested} exceeds limit {limit}; frame refused"
            ),
        }
    }
}

impl std::error::Error for RenderError {}

/// Checks the geometry against the buffer length.
pub fn check_frame(spec: &FrameSpec, buf_len: usize) -> Result<(), RenderError> {
    if spec.width == 0 || spec.height == 0 {
        return Err(RenderError::BadFrame("width and height must be at least 1"));
    }
    if spec.width > 1 << 16 || spec.height > 1 << 16 {
        return Err(RenderError::BadFrame(
            "width and height must be at most 65536",
        ));
    }
    if u64::from(spec.width) * u64::from(spec.height) > MAX_DISPLAY_PIXELS {
        return Err(RenderError::WorkLimit {
            requested: u128::from(spec.width) * u128::from(spec.height),
            limit: u128::from(MAX_DISPLAY_PIXELS),
        });
    }
    if !spec.stride.is_multiple_of(4) || u64::from(spec.stride) < u64::from(spec.width) * 4 {
        return Err(RenderError::BadFrame(
            "stride must be a multiple of 4 and at least width * 4",
        ));
    }
    let required = frame_len_bytes(spec);
    if required > MAX_FRAME_BYTES {
        return Err(RenderError::WorkLimit {
            requested: u128::from(required),
            limit: u128::from(MAX_FRAME_BYTES),
        });
    }
    if buf_len < frame_len(spec) {
        return Err(RenderError::BadFrame(
            "buffer is shorter than stride * height",
        ));
    }
    Ok(())
}

/// Conservative work charge before list validation or any frame write. A line stroke is charged
/// for every pixel along both frame axes; rectangles for every pixel; circle scans for both axes.
/// Each line stroke also pays 128 setup units for analytical clipping and integer square roots.
/// Text is charged at the checked maximum stroke count per byte. Layer-table scans are
/// charged for all layers because `draw_layer` visits each table once per used layer.
fn check_render_work(l: &DisplayList, spec: &FrameSpec) -> Result<(), RenderError> {
    check_charge(render_work_charge(l, spec)?)
}

/// The conservative work charge [`rasterize`] checks against [`MAX_RENDER_WORK`], for reporting.
/// Refused with [`RenderError::WorkLimit`] when a table is beyond its row limit.
pub fn render_work_charge(l: &DisplayList, spec: &FrameSpec) -> Result<u128, RenderError> {
    let w = u128::from(spec.width);
    let h = u128::from(spec.height);
    let pixels = w * h;
    let axis = w + h;
    let rows = [
        l.lines.x0.len(),
        l.rects.x0.len(),
        l.circles.x.len(),
        l.polylines.start.len(),
        l.texts.x.len(),
    ]
    .iter()
    .try_fold(0u128, |sum, n| sum.checked_add(*n as u128));
    let Some(rows) = rows else {
        return Err(RenderError::WorkLimit {
            requested: u128::MAX,
            limit: MAX_RENDER_WORK,
        });
    };
    let poly = l.poly_x.len() as u128;
    let text = l.text.len() as u128;
    if rows > (MAX_LIST_ROWS as u128) * 5
        || poly > MAX_LIST_ROWS as u128
        || text > MAX_LIST_TEXT_BYTES as u128
    {
        return Err(RenderError::WorkLimit {
            requested: rows.saturating_add(poly).saturating_add(text),
            limit: MAX_RENDER_WORK,
        });
    }
    // Lists are validated immediately before this function. Charge the actual visits made by
    // every span, rather than assuming spans partition the shared vertex/string tables.
    let poly_visits = l
        .polylines
        .len
        .iter()
        .fold(0u128, |sum, n| sum.saturating_add(u128::from(*n)));
    let text_visits = l
        .texts
        .len
        .iter()
        .fold(0u128, |sum, n| sum.saturating_add(u128::from(*n)));
    let charged = pixels * 2
        + rows * (MAX_LAYERS as u128 + 16)
        + rect_pixels(l, spec)
        + (l.circles.x.len() as u128) * (axis * 64 + 128)
        + (l.lines.x0.len() as u128 + poly_visits) * (axis * 2 + 128)
        + text_visits * MAX_GLYPH_STROKES as u128 * (axis * 2 + 128);
    Ok(charged)
}

/// The pixels the rectangles of `l` can write in a frame of `spec`: each one's area as
/// [`fill_rect`] clips it to the frame, so a 16-pixel marker costs what it covers and not the whole
/// frame (a scope of thousands of markers at 3840x2160 would otherwise be refused for a bound far
/// above what is drawn). A table that is not the same length in every column charges what the
/// shortest holds plus the full frame for each row beyond it, which [`rasterize`] refuses anyway.
fn rect_pixels(l: &DisplayList, spec: &FrameSpec) -> u128 {
    let (w, h) = (i64::from(spec.width), i64::from(spec.height));
    let r = &l.rects;
    let shared = r.x0.len().min(r.y0.len()).min(r.x1.len()).min(r.y1.len());
    let extra = (r.x0.len().max(r.y0.len()).max(r.x1.len()).max(r.y1.len()) - shared) as u128;
    let mut sum = extra * u128::from(spec.width) * u128::from(spec.height);
    for i in 0..shared {
        let (Some(&x0), Some(&y0), Some(&x1), Some(&y1)) =
            (r.x0.get(i), r.y0.get(i), r.x1.get(i), r.y1.get(i))
        else {
            continue;
        };
        let (x0, y0, x1, y1) = (i64::from(x0), i64::from(y0), i64::from(x1), i64::from(y1));
        let left = ((x0.min(x1) + 8) >> 4).max(0);
        let right = ((x0.max(x1) + 8) >> 4).min(w);
        let top = ((y0.min(y1) + 8) >> 4).max(0);
        let bottom = ((y0.max(y1) + 8) >> 4).min(h);
        // A rectangle clipped to nothing has no width or no height, and is charged nothing.
        let (across, down) = ((right - left).max(0), (bottom - top).max(0));
        sum += u128::try_from(across * down).unwrap_or(0);
    }
    sum
}

/// Refuses a charge above [`MAX_RENDER_WORK`]; the charge equal to it is accepted.
fn check_charge(charged: u128) -> Result<(), RenderError> {
    if charged > MAX_RENDER_WORK {
        return Err(RenderError::WorkLimit {
            requested: charged,
            limit: MAX_RENDER_WORK,
        });
    }
    Ok(())
}

/// The geometry and bytes a primitive draws into.
pub(crate) struct Canvas<'a> {
    pub(crate) buf: &'a mut [u8],
    pub(crate) w: i64,
    pub(crate) h: i64,
    pub(crate) stride: i64,
    /// The pixel rows `lo..hi` this canvas writes; the whole frame is `0..h`. A primitive is
    /// clipped to the frame as ever and a write outside these rows is dropped, so a band redraw
    /// writes exactly the pixels of the whole draw that lie in the band.
    pub(crate) lo: i64,
    pub(crate) hi: i64,
}

/// Writes one pixel; a position outside the frame writes nothing.
fn put(c: &mut Canvas<'_>, bytes: [u8; 4], x: i64, y: i64) {
    if x < 0 || y < c.lo || x >= c.w || y >= c.hi {
        return;
    }
    let off = y * c.stride + x * 4;
    let Ok(off) = usize::try_from(off) else {
        return;
    };
    if let Some(px) = c.buf.get_mut(off..).and_then(|s| s.first_chunk_mut::<4>()) {
        *px = bytes;
    }
}

pub(crate) fn clamp(v: i32) -> i64 {
    i64::from(v).clamp(-LIMIT, LIMIT)
}

/// The pixel containing a 1/16 pixel coordinate.
fn px(v: i64) -> i64 {
    v >> 4
}

/// Smallest `i` in `lo..=hi` with `pred(i)`, for a predicate false-then-true along the range.
fn first_true(lo: i64, hi: i64, pred: impl Fn(i64) -> bool) -> Option<i64> {
    if lo > hi || !pred(hi) {
        return None;
    }
    let (mut a, mut b) = (lo, hi);
    while a < b {
        let mid = a + (b - a) / 2;
        if pred(mid) {
            b = mid;
        } else {
            a = mid + 1;
        }
    }
    Some(a)
}

/// Draws a line between two points given in 1/16 pixel.
fn draw_line(c: &mut Canvas<'_>, bytes: [u8; 4], p0: (i64, i64), p1: (i64, i64)) {
    let (px0, py0) = (px(p0.0.clamp(-LIMIT, LIMIT)), px(p0.1.clamp(-LIMIT, LIMIT)));
    let (px1, py1) = (px(p1.0.clamp(-LIMIT, LIMIT)), px(p1.1.clamp(-LIMIT, LIMIT)));
    let steep = (py1 - py0).abs() > (px1 - px0).abs();
    // Major axis m (the one that steps by one each pixel) and minor axis n.
    let (m0, n0, m1, n1) = if steep {
        (py0, px0, py1, px1)
    } else {
        (px0, py0, px1, py1)
    };
    // Canonical direction: the same pixels whichever end is given first.
    let (m0, n0, m1, n1) = if m0 <= m1 {
        (m0, n0, m1, n1)
    } else {
        (m1, n1, m0, n0)
    };
    let dm = m1 - m0;
    let dn: i64 = n1 - n0;
    let adn = dn.abs();
    let sgn = i64::signum(dn);
    let (m_size, n_size) = if steep { (c.h, c.w) } else { (c.w, c.h) };
    // Steps along the major axis whose major coordinate is inside the frame.
    let lo = (-m0).max(0);
    let hi = dm.min(m_size - 1 - m0);
    if lo > hi {
        return;
    }
    // Offset along the minor axis after `i` steps; not decreasing in `i`.
    let k_at = |i: i64| -> i64 {
        if dm == 0 {
            0
        } else {
            (2 * adn * i + dm) / (2 * dm)
        }
    };
    // The minor coordinate is n0 + sgn * k; keep the steps where it lies in 0..n_size.
    let inside = |n: i64| (0..n_size).contains(&n);
    let (lo, hi) = if sgn == 0 {
        if !inside(n0) {
            return;
        }
        (lo, hi)
    } else if inside(n0) && inside(n1) {
        // The minor coordinate never leaves the range between two ends inside it.
        (lo, hi)
    } else {
        let (k_min, k_max) = if sgn > 0 {
            (-n0, n_size - 1 - n0)
        } else {
            (n0 - (n_size - 1), n0)
        };
        let Some(first) = first_true(lo, hi, |i| k_at(i) >= k_min) else {
            return;
        };
        // Last step with k <= k_max: one before the first step with k > k_max.
        let last = match first_true(first, hi, |i| k_at(i) > k_max) {
            Some(i) => i - 1,
            None => hi,
        };
        if first > last {
            return;
        }
        (first, last)
    };
    let two_dm = 2 * dm;
    let (mut k, mut r) = if dm == 0 {
        (0, 0)
    } else {
        let t = 2 * adn * lo + dm;
        (t / two_dm, t % two_dm)
    };
    let mut i = lo;
    while i <= hi {
        let (m, n) = (m0 + i, n0 + sgn * k);
        if steep {
            put(c, bytes, n, m);
        } else {
            put(c, bytes, m, n);
        }
        r += 2 * adn;
        if r >= two_dm && dm != 0 {
            r -= two_dm;
            k += 1;
        }
        i += 1;
    }
}

/// Draws a line `width` pixels wide, 1 or 2. A two pixel line is the one pixel line and a copy of
/// it moved one pixel along its minor axis (down for a shallow line, right for a steep one), so it
/// is two pixels thick measured along that axis and at least 1.41 pixels thick across the line.
/// Both copies are clipped exactly like any line, so the result is deterministic and exact.
pub(crate) fn draw_line_w(
    c: &mut Canvas<'_>,
    bytes: [u8; 4],
    p0: (i64, i64),
    p1: (i64, i64),
    width: u8,
) {
    draw_line(c, bytes, p0, p1);
    if width >= 2 {
        let shallow = (p1.0 - p0.0).abs() >= (p1.1 - p0.1).abs();
        let (ox, oy) = if shallow { (0, 16) } else { (16, 0) };
        draw_line(c, bytes, (p0.0 + ox, p0.1 + oy), (p1.0 + ox, p1.1 + oy));
    }
}

/// Dash length and period of a dashed polyline, 1/16 pixel. A dash from 0 to 7 pixels lights the
/// 8 pixels 0 to 7 (both ends are drawn); the 6 pixels to the next period are off.
const DASH_ON: i128 = 7 * 16;
const DASH_PERIOD: i128 = 14 * 16;

/// A fraction `(numerator, denominator)` with a positive denominator.
type Frac = (i128, i128);

fn frac_lt(a: Frac, b: Frac) -> bool {
    a.0 * b.1 < b.0 * a.1
}

/// The part of the segment `a` to `b` (as fractions of its length) inside a `w` by `h` pixel
/// canvas widened by one pixel, by Liang-Barsky in exact integers; `None` when none of it is.
fn visible_span(w: i64, h: i64, a: (i64, i64), b: (i64, i64)) -> Option<(Frac, Frac)> {
    let (lo_x, hi_x) = (-16_i128, (i128::from(w) + 1) * 16);
    let (lo_y, hi_y) = (-16_i128, (i128::from(h) + 1) * 16);
    let (ax, ay) = (i128::from(a.0), i128::from(a.1));
    let (dx, dy) = (i128::from(b.0) - ax, i128::from(b.1) - ay);
    let mut lo: Frac = (0, 1);
    let mut hi: Frac = (1, 1);
    // Each bound is `p * t <= q`.
    for (p, q) in [
        (-dx, ax - lo_x),
        (dx, hi_x - ax),
        (-dy, ay - lo_y),
        (dy, hi_y - ay),
    ] {
        match p.cmp(&0) {
            Ordering::Equal => {
                if q < 0 {
                    return None;
                }
            }
            Ordering::Less => {
                let t = (-q, -p);
                if frac_lt(lo, t) {
                    lo = t;
                }
            }
            Ordering::Greater => {
                let t = (q, p);
                if frac_lt(t, hi) {
                    hi = t;
                }
            }
        }
    }
    (!frac_lt(hi, lo)).then_some((lo, hi))
}

/// The most dashes one segment can have inside a `w` by `h` pixel canvas widened by a pixel: its
/// visible part is no longer than the sum of the two sides, and a dash starts every period, plus
/// the one before the first visible point and the one after the last.
fn max_dashes(w: i64, h: i64) -> i128 {
    let span = i128::from(w)
        .saturating_add(i128::from(h))
        .saturating_add(2)
        .saturating_mul(16);
    i128::div_euclid(span, DASH_PERIOD).saturating_add(3)
}

/// Calls `dash` with the end points of every dash of the polyline `xs`, `ys` (1/16 pixel) that can
/// touch a `w` by `h` pixel canvas, 7 pixels long every 14, the pattern running on unbroken from one
/// vertex to the next. A one-vertex polyline is one zero length dash. The dashes of a segment are
/// the periods from the one holding the first visible point to the one holding the last, a count
/// fixed by the visible length alone (at most the canvas diagonal over the period, plus two), so
/// the loop is a bounded range and a segment far longer than the canvas costs no more.
fn for_each_dash(
    w: i64,
    h: i64,
    xs: &[i32],
    ys: &[i32],
    mut dash: impl FnMut((i64, i64), (i64, i64)),
) {
    let mut phase: i128 = 0;
    let mut prev: Option<(i64, i64)> = None;
    for (x, y) in xs.iter().zip(ys) {
        let cur = (i64::from(*x), i64::from(*y));
        let Some(a) = prev.replace(cur) else {
            if xs.len() == 1 {
                dash(cur, cur);
            }
            continue;
        };
        let (dx, dy) = (i128::from(cur.0 - a.0), i128::from(cur.1 - a.1));
        let len = i128::try_from((dx * dx + dy * dy).unsigned_abs().isqrt()).unwrap_or(0);
        if len == 0 {
            continue;
        }
        if let Some((lo, hi)) = visible_span(w, h, a, cur) {
            let d_lo = lo.0 * len / lo.1;
            let d_hi = hi.0 * len / hi.1 + 1;
            let point = |d: i128| {
                let at = |origin: i64, delta: i128| {
                    let off = i128::div_euclid(delta * d + len / 2, len);
                    i64::try_from(i128::from(origin) + off).unwrap_or(origin)
                };
                (at(a.0, dx), at(a.1, dy))
            };
            let k_lo = (phase + d_lo) / DASH_PERIOD;
            let k_hi = (phase + d_hi) / DASH_PERIOD;
            // Never more dashes than the canvas can hold, whatever the arithmetic above gave.
            for k in k_lo..=k_hi.min(k_lo.saturating_add(max_dashes(w, h))) {
                let start = k * DASH_PERIOD - phase;
                let (s, e) = (start.max(0), (start + DASH_ON).min(len));
                if e >= s {
                    dash(point(s), point(e));
                }
            }
        }
        // The distance walked so far; only its remainder by the period matters, and it cannot
        // overflow (a segment is under 2^34 long and a list has under 2^32 vertices).
        phase += len;
    }
}

/// Draws a polyline as dashes (see [`for_each_dash`]).
pub(crate) fn draw_dashed_polyline(
    c: &mut Canvas<'_>,
    bytes: [u8; 4],
    xs: &[i32],
    ys: &[i32],
    width: u8,
) {
    let (w, h) = (c.w, c.h);
    for_each_dash(w, h, xs, ys, |p, q| draw_line_w(c, bytes, p, q, width));
}

/// Fills the pixels whose centres lie inside the rectangle between two corners.
pub(crate) fn fill_rect(c: &mut Canvas<'_>, bytes: [u8; 4], x0: i64, y0: i64, x1: i64, y1: i64) {
    let (xa, xb) = (x0.min(x1), x0.max(x1));
    let (ya, yb) = (y0.min(y1), y0.max(y1));
    let left = ((xa + 8) >> 4).max(0);
    let right = ((xb + 8) >> 4).min(c.w);
    let top = ((ya + 8) >> 4).max(0);
    let bottom = ((yb + 8) >> 4).min(c.h);
    if left >= right || top >= bottom {
        return;
    }
    for y in top..bottom {
        // Only the rows of the canvas's window (the whole frame, or a band of it).
        if y < c.lo || y >= c.hi {
            continue;
        }
        let (Ok(a), Ok(b)) = (
            usize::try_from(y * c.stride + left * 4),
            usize::try_from(y * c.stride + right * 4),
        ) else {
            continue;
        };
        if let Some(row) = c.buf.get_mut(a..b) {
            for p in row.as_chunks_mut::<4>().0 {
                *p = bytes;
            }
        }
    }
}

/// Square root rounded to nearest, for `v < 2^62`.
fn round_sqrt(v: i64) -> i64 {
    let s = u64::try_from(v.max(0))
        .unwrap_or(0)
        .saturating_mul(4)
        .isqrt();
    i64::try_from(s.div_ceil(2)).unwrap_or(0)
}

/// Draws a circle outline. Each row of the circle that is on screen contributes its two end
/// pixels and each column its two end pixels, which together leave no gaps; the work is bounded by
/// the frame size, not the radius, so a circle far larger than the screen costs no more.
pub(crate) fn draw_circle(c: &mut Canvas<'_>, bytes: [u8; 4], x16: i64, y16: i64, r16: i64) {
    let cx = px(x16.clamp(-LIMIT, LIMIT));
    let cy = px(y16.clamp(-LIMIT, LIMIT));
    let r = (r16.clamp(0, LIMIT) + 8) >> 4;
    if cx + r < 0 || cx - r >= c.w || cy + r < 0 || cy - r >= c.h {
        return;
    }
    let r2 = r * r;
    for dy in (-r).max(-cy)..=r.min(c.h - 1 - cy) {
        let x = round_sqrt(r2 - dy * dy);
        put(c, bytes, cx + x, cy + dy);
        put(c, bytes, cx - x, cy + dy);
    }
    for dx in (-r).max(-cx)..=r.min(c.w - 1 - cx) {
        let y = round_sqrt(r2 - dx * dx);
        put(c, bytes, cx + dx, cy + y);
        put(c, bytes, cx + dx, cy - y);
    }
}

/// Draws a string. `(x16, y16)` is the anchor, 1/16 pixel; `size` is the cap height in pixels.
pub(crate) fn draw_text(
    c: &mut Canvas<'_>,
    bytes: [u8; 4],
    x16: i64,
    y16: i64,
    size: i64,
    align: u8,
    s: &str,
) {
    // A grid unit is size / CAP_HEIGHT pixels, so u units are u * size * 16 / CAP_HEIGHT in 1/16.
    let unit16 = |u: i64| (u * size * 16) / i64::from(CAP_HEIGHT);
    let left = crate::core::font::text_origin_x16(
        x16.clamp(-LIMIT, LIMIT) as i32,
        size as u8,
        align,
        s.chars().count(),
    );
    let top = y16.clamp(-LIMIT, LIMIT);
    let mut origin = left;
    for ch in s.chars() {
        for st in strokes_of(ch) {
            let [a, b, cc, d] = *st;
            draw_line(
                c,
                bytes,
                (origin + unit16(i64::from(a)), top + unit16(i64::from(b))),
                (origin + unit16(i64::from(cc)), top + unit16(i64::from(d))),
            );
        }
        origin += unit16(i64::from(ADVANCE));
    }
}

/// Checks a list's internal consistency. The fields are public, so the rasterizer does not trust
/// that [`crate::core::list`]'s pushes built it.
pub fn validate_list(l: &DisplayList) -> Result<(), RenderError> {
    if l.faulted {
        return Err(RenderError::FaultedList);
    }
    let n = l.lines.x0.len();
    if [
        l.lines.y0.len(),
        l.lines.x1.len(),
        l.lines.y1.len(),
        l.lines.colour.len(),
        l.lines.layer.len(),
        l.lines.width.len(),
    ]
    .iter()
    .any(|&k| k != n)
    {
        return Err(RenderError::BadList("line columns differ in length"));
    }
    let n = l.rects.x0.len();
    if [
        l.rects.y0.len(),
        l.rects.x1.len(),
        l.rects.y1.len(),
        l.rects.colour.len(),
        l.rects.layer.len(),
    ]
    .iter()
    .any(|&k| k != n)
    {
        return Err(RenderError::BadList("rect columns differ in length"));
    }
    let n = l.circles.x.len();
    if [
        l.circles.y.len(),
        l.circles.r.len(),
        l.circles.colour.len(),
        l.circles.layer.len(),
    ]
    .iter()
    .any(|&k| k != n)
    {
        return Err(RenderError::BadList("circle columns differ in length"));
    }
    let n = l.polylines.start.len();
    if [
        l.polylines.len.len(),
        l.polylines.colour.len(),
        l.polylines.layer.len(),
        l.polylines.width.len(),
    ]
    .iter()
    .any(|&k| k != n)
        || l.poly_x.len() != l.poly_y.len()
    {
        return Err(RenderError::BadList("polyline columns differ in length"));
    }
    let n = l.texts.x.len();
    if [
        l.texts.y.len(),
        l.texts.size.len(),
        l.texts.align.len(),
        l.texts.start.len(),
        l.texts.len.len(),
        l.texts.colour.len(),
        l.texts.layer.len(),
    ]
    .iter()
    .any(|&k| k != n)
    {
        return Err(RenderError::BadList("text columns differ in length"));
    }
    let styled = |colour: &[u8], layer: &[u8]| {
        colour.iter().all(|&c| usize::from(c) < PALETTE_LEN)
            && layer.iter().all(|&y| usize::from(y) < MAX_LAYERS)
    };
    if !styled(&l.lines.colour, &l.lines.layer)
        || !styled(&l.rects.colour, &l.rects.layer)
        || !styled(&l.circles.colour, &l.circles.layer)
        || !styled(&l.polylines.colour, &l.polylines.layer)
        || !styled(&l.texts.colour, &l.texts.layer)
    {
        return Err(RenderError::BadList(
            "a colour or layer index is out of range",
        ));
    }
    if !l.lines.width.iter().all(|w| (1..=2).contains(w))
        || !l
            .polylines
            .width
            .iter()
            .all(|w| (1..=2).contains(&(w & !WIDTH_DASHED)))
    {
        return Err(RenderError::BadList("a line width is not 1 or 2"));
    }
    if l.circles.r.iter().any(|&r| r < 0) {
        return Err(RenderError::BadList("a circle radius is negative"));
    }
    for (s, n) in l.polylines.start.iter().zip(&l.polylines.len) {
        let end = u64::from(*s) + u64::from(*n);
        if end > l.poly_x.len() as u64 {
            return Err(RenderError::BadList(
                "a polyline runs past the vertex array",
            ));
        }
    }
    for (i, (s, n)) in l.texts.start.iter().zip(&l.texts.len).enumerate() {
        let (s, n) = (*s as usize, *n as usize);
        let ok = s.checked_add(n).and_then(|e| l.text.get(s..e)).is_some();
        if !ok {
            return Err(RenderError::BadList(
                "a text span is not a string of the table",
            ));
        }
        if l.texts.size.get(i).copied().unwrap_or(0) == 0 {
            return Err(RenderError::BadList("a text size is zero"));
        }
    }
    Ok(())
}

/// Every check that comes before the first pixel is written: the frame, the table lengths, the
/// list and the render work.
pub(crate) fn prepare(
    l: &DisplayList,
    spec: &FrameSpec,
    buf_len: usize,
) -> Result<(), RenderError> {
    check_frame(spec, buf_len)?;
    if [
        l.lines.x0.len(),
        l.lines.y0.len(),
        l.lines.x1.len(),
        l.lines.y1.len(),
        l.lines.colour.len(),
        l.lines.layer.len(),
        l.lines.width.len(),
        l.rects.x0.len(),
        l.rects.y0.len(),
        l.rects.x1.len(),
        l.rects.y1.len(),
        l.rects.colour.len(),
        l.rects.layer.len(),
        l.circles.x.len(),
        l.circles.y.len(),
        l.circles.r.len(),
        l.circles.colour.len(),
        l.circles.layer.len(),
        l.polylines.start.len(),
        l.polylines.len.len(),
        l.polylines.colour.len(),
        l.polylines.layer.len(),
        l.polylines.width.len(),
        l.texts.x.len(),
        l.texts.y.len(),
        l.texts.size.len(),
        l.texts.align.len(),
        l.texts.start.len(),
        l.texts.len.len(),
        l.texts.colour.len(),
        l.texts.layer.len(),
        l.poly_x.len(),
        l.poly_y.len(),
    ]
    .iter()
    .any(|&n| n > MAX_LIST_ROWS)
        || l.text.len() > MAX_LIST_TEXT_BYTES
    {
        return Err(RenderError::WorkLimit {
            requested: MAX_RENDER_WORK.saturating_add(1),
            limit: MAX_RENDER_WORK,
        });
    }
    validate_list(l)?;
    check_render_work(l, spec)
}

/// Clears the frame to palette entry 0 and draws the list. An error leaves the buffer untouched:
/// the list and the frame are validated before any pixel is written. The padding at the end of
/// each row (stride beyond width) is never written.
pub fn rasterize(l: &DisplayList, spec: &FrameSpec, buf: &mut [u8]) -> Result<(), RenderError> {
    rasterize_in(l, spec, buf, &PALETTE)
}

/// [`rasterize`] with the colours of `table` in place of the product palette: entry `i` of the table is the colour
/// of palette index `i`. With the product table it draws exactly what [`rasterize`] draws.
pub fn rasterize_in(
    l: &DisplayList,
    spec: &FrameSpec,
    buf: &mut [u8],
    table: &[u32; PALETTE_LEN],
) -> Result<(), RenderError> {
    prepare(l, spec, buf.len())?;
    clear_frame(spec, buf, table);
    let mut c = Canvas {
        buf,
        w: i64::from(spec.width),
        h: i64::from(spec.height),
        stride: i64::from(spec.stride),
        lo: 0,
        hi: i64::from(spec.height),
    };
    for layer in 0..MAX_LAYERS as u8 {
        if l.layers_used & (1 << layer) != 0 {
            draw_layer(&mut c, l, layer, table);
        }
    }
    Ok(())
}

/// [`rasterize_in`] without the clearing: the list is drawn over what the buffer already holds. The browser demo draws
/// its flyouts and the notes under its data blocks this way, from a list of their own over the frame of the scope, so the
/// scope's list and its pinned room are untouched. The same checks are made, and an error leaves the buffer untouched.
pub fn rasterize_over_in(
    l: &DisplayList,
    spec: &FrameSpec,
    buf: &mut [u8],
    table: &[u32; PALETTE_LEN],
) -> Result<(), RenderError> {
    prepare(l, spec, buf.len())?;
    let mut c = Canvas {
        buf,
        w: i64::from(spec.width),
        h: i64::from(spec.height),
        stride: i64::from(spec.stride),
        lo: 0,
        hi: i64::from(spec.height),
    };
    for layer in 0..MAX_LAYERS as u8 {
        if l.layers_used & (1 << layer) != 0 {
            draw_layer(&mut c, l, layer, table);
        }
    }
    Ok(())
}

/// Sets every visible pixel to palette entry 0; the padding at the end of a row is not touched.
pub(crate) fn clear_frame(spec: &FrameSpec, buf: &mut [u8], table: &[u32; PALETTE_LEN]) {
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    let bg = table
        .get(usize::from(BACKGROUND))
        .map_or([0; 4], |c| u32::to_le_bytes(*c));
    for row in buf.chunks_exact_mut(stride).take(height) {
        if let Some(visible) = row.get_mut(..width * 4) {
            for p in visible.as_chunks_mut::<4>().0 {
                *p = bg;
            }
        }
    }
}

/// Draws one layer: rectangles, circles, polylines, lines, text, each in list order.
fn draw_layer(c: &mut Canvas<'_>, l: &DisplayList, layer: u8, table: &[u32; PALETTE_LEN]) {
    let colour = |i: u8| {
        table
            .get(usize::from(i))
            .map_or([0; 4], |c| u32::to_le_bytes(*c))
    };
    let r = &l.rects;
    for (((((x0, y0), x1), y1), k), ly) in
        r.x0.iter()
            .zip(&r.y0)
            .zip(&r.x1)
            .zip(&r.y1)
            .zip(&r.colour)
            .zip(&r.layer)
    {
        if *ly == layer {
            fill_rect(
                c,
                colour(*k),
                clamp(*x0),
                clamp(*y0),
                clamp(*x1),
                clamp(*y1),
            );
        }
    }
    let ci = &l.circles;
    for ((((x, y), rad), k), ly) in
        ci.x.iter()
            .zip(&ci.y)
            .zip(&ci.r)
            .zip(&ci.colour)
            .zip(&ci.layer)
    {
        if *ly == layer {
            draw_circle(c, colour(*k), i64::from(*x), i64::from(*y), i64::from(*rad));
        }
    }
    let p = &l.polylines;
    for ((((s, n), k), ly), w) in p
        .start
        .iter()
        .zip(&p.len)
        .zip(&p.colour)
        .zip(&p.layer)
        .zip(&p.width)
    {
        if *ly != layer {
            continue;
        }
        let (s, n) = (*s as usize, *n as usize);
        let (Some(xs), Some(ys)) = (l.poly_x.get(s..s + n), l.poly_y.get(s..s + n)) else {
            continue;
        };
        let b = colour(*k);
        if w & WIDTH_DASHED != 0 {
            draw_dashed_polyline(c, b, xs, ys, w & !WIDTH_DASHED);
            continue;
        }
        let mut prev: Option<(i64, i64)> = None;
        for (x, y) in xs.iter().zip(ys) {
            let cur = (i64::from(*x), i64::from(*y));
            // A one-vertex polyline is a point.
            draw_line_w(c, b, prev.unwrap_or(cur), cur, *w);
            prev = Some(cur);
        }
    }
    let ln = &l.lines;
    for ((((((x0, y0), x1), y1), k), ly), w) in ln
        .x0
        .iter()
        .zip(&ln.y0)
        .zip(&ln.x1)
        .zip(&ln.y1)
        .zip(&ln.colour)
        .zip(&ln.layer)
        .zip(&ln.width)
    {
        if *ly == layer {
            draw_line_w(
                c,
                colour(*k),
                (i64::from(*x0), i64::from(*y0)),
                (i64::from(*x1), i64::from(*y1)),
                *w,
            );
        }
    }
    let t = &l.texts;
    for (i, (((((x, y), size), align), k), ly)) in
        t.x.iter()
            .zip(&t.y)
            .zip(&t.size)
            .zip(&t.align)
            .zip(&t.colour)
            .zip(&t.layer)
            .enumerate()
    {
        if *ly != layer {
            continue;
        }
        let (Some(s), Some(n)) = (t.start.get(i), t.len.get(i)) else {
            continue;
        };
        let (s, n) = (*s as usize, *n as usize);
        if let Some(text) = l.text.get(s..s + n) {
            draw_text(
                c,
                colour(*k),
                i64::from(*x),
                i64::from(*y),
                i64::from(*size),
                *align,
                text,
            );
        }
    }
}

/// SHA-256 of the visible pixels: each row's `width * 4` bytes in order, so the padding at the end
/// of a row and the stride do not matter. The same picture has the same digest in any buffer.
pub fn frame_digest(spec: &FrameSpec, buf: &[u8]) -> Result<Digest, RenderError> {
    frame_digest_with(spec, buf, Sha256::new())
}

/// [`frame_digest`] with the hasher chosen by the caller, so a shell can bring a faster one that
/// gives the same digest.
pub fn frame_digest_with(
    spec: &FrameSpec,
    buf: &[u8],
    mut h: Sha256,
) -> Result<Digest, RenderError> {
    check_frame(spec, buf.len())?;
    let (width, stride, height) = (
        spec.width as usize,
        spec.stride as usize,
        spec.height as usize,
    );
    for row in buf.chunks_exact(stride).take(height) {
        let visible = row
            .get(..width * 4)
            .ok_or(RenderError::BadFrame("short row"))?;
        h.update(visible).map_err(|_| RenderError::Hash)?;
    }
    Ok(h.finalize())
}

/// Draws the list and returns the SHA-256 of the frame.
pub fn render(l: &DisplayList, spec: &FrameSpec, buf: &mut [u8]) -> Result<Digest, RenderError> {
    rasterize(l, spec, buf)?;
    frame_digest(spec, buf)
}

/// [`render`] in the colours of `table` ([`rasterize_in`]).
pub fn render_in(
    l: &DisplayList,
    spec: &FrameSpec,
    buf: &mut [u8],
    table: &[u32; PALETTE_LEN],
) -> Result<Digest, RenderError> {
    rasterize_in(l, spec, buf, table)?;
    frame_digest(spec, buf)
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
    use crate::core::list::*;
    use crate::core::list::{ALIGN_CENTRE, ALIGN_RIGHT};
    use crate::core::palette::{bytes_of, PALETTE, TEXT};

    // REQ: OA-DSP-008
    #[test]
    fn shared_text_bounds_enclose_every_rendered_glyph_pixel() {
        let spec = FrameSpec {
            width: 256,
            height: 128,
            stride: 256 * 4,
        };
        for size in [9, 10, 12, 23] {
            for align in [0, 1, 2] {
                let text = "SYN0036,?";
                let at = (128 * 16 + 7, 40 * 16 + 13);
                let b = crate::core::font::text_block_bounds_px(
                    at,
                    size,
                    align,
                    text.chars().count(),
                    1,
                    u32::from(size) + 2,
                );
                let mut list = list_new(ListCaps {
                    lines: 0,
                    rects: 0,
                    circles: 0,
                    polylines: 0,
                    poly_vertices: 0,
                    texts: 1,
                    text_bytes: 32,
                })
                .unwrap();
                push_text(&mut list, at, size, align, TEXT, 1, text).unwrap();
                let mut pixels = vec![0; frame_len(&spec)];
                rasterize(&list, &spec, &mut pixels).unwrap();
                let bg = bytes_of(BACKGROUND).unwrap();
                let mut ink = 0;
                for (offset, p) in pixels.chunks_exact(4).enumerate() {
                    if p != bg {
                        let x = (offset % 256) as i32;
                        let y = (offset / 256) as i32;
                        assert!(
                            x >= b.x0 && x < b.x1 && y >= b.y0 && y < b.y1,
                            "size{size} align{align}: ({x},{y}) outside {b:?}"
                        );
                        ink += 1;
                    }
                }
                assert!(ink > 0);
            }
        }
    }

    // REQ: OA-DSP-053
    #[test]
    fn frame_work_refusal_leaves_pixels_untouched_and_retry_succeeds() {
        let l = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        })
        .unwrap();
        let over = FrameSpec {
            width: 8193,
            height: 8192,
            stride: 8193 * 4,
        };
        assert!(matches!(
            check_frame(&over, frame_len(&over)),
            Err(RenderError::WorkLimit { .. })
        ));

        let ok = FrameSpec {
            width: 2,
            height: 2,
            stride: 8,
        };
        let mut retry = vec![0xA5; frame_len(&ok)];
        assert!(rasterize(&l, &ok, &mut retry).is_ok());
        let bg = bytes_of(BACKGROUND).unwrap_or([0; 4]);
        assert!(retry.chunks_exact(4).all(|p| p == bg));
    }

    // REQ: OA-DSP-053
    #[test]
    fn repeated_polyline_and_text_spans_are_charged_by_actual_visits() {
        let spec = FrameSpec {
            width: 4096,
            height: 1,
            stride: 4096 * 4,
        };
        let mut repeated = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 3000,
            poly_vertices: 1000,
            texts: 0,
            text_bytes: 0,
        })
        .unwrap();
        repeated.poly_x.resize(1000, 0);
        repeated.poly_y.resize(1000, 0);
        repeated.polylines.start.resize(3000, 0);
        repeated.polylines.len.resize(3000, 1000);
        repeated.polylines.colour.resize(3000, TEXT);
        repeated.polylines.layer.resize(3000, 0);
        repeated.polylines.width.resize(3000, 1);
        repeated.layers_used = 1;
        let mut buf = vec![0xA5; frame_len(&spec)];
        assert!(matches!(
            rasterize(&repeated, &spec, &mut buf),
            Err(RenderError::WorkLimit { .. })
        ));
        assert!(buf.iter().all(|&b| b == 0xA5));

        let mut repeated_text = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 3000,
            text_bytes: 1000,
        })
        .unwrap();
        repeated_text.text = "A".repeat(1000);
        repeated_text.texts.x.resize(3000, 0);
        repeated_text.texts.y.resize(3000, 0);
        repeated_text.texts.size.resize(3000, 1);
        repeated_text.texts.align.resize(3000, ALIGN_LEFT);
        repeated_text.texts.start.resize(3000, 0);
        repeated_text.texts.len.resize(3000, 1000);
        repeated_text.texts.colour.resize(3000, TEXT);
        repeated_text.texts.layer.resize(3000, 0);
        repeated_text.layers_used = 1;
        assert!(matches!(
            rasterize(&repeated_text, &spec, &mut buf),
            Err(RenderError::WorkLimit { .. })
        ));
        assert!(buf.iter().all(|&b| b == 0xA5));
    }
    use oa_sha256::to_hex;

    const GUARD: usize = 64;
    const PAD: u8 = 0xAB;

    /// A frame buffer with padding at the end of every row and a guard after the last row, all
    /// filled with a marker the rasterizer must never overwrite.
    struct Fb {
        spec: FrameSpec,
        buf: Vec<u8>,
    }

    fn fb(w: u32, h: u32, extra_px: u32) -> Fb {
        let spec = FrameSpec {
            width: w,
            height: h,
            stride: (w + extra_px) * 4,
        };
        Fb {
            spec,
            buf: vec![PAD; frame_len(&spec) + GUARD],
        }
    }

    fn big() -> ListCaps {
        ListCaps {
            lines: 64,
            rects: 64,
            circles: 64,
            polylines: 64,
            poly_vertices: 256,
            texts: 64,
            text_bytes: 4096,
        }
    }

    /// Nothing outside the visible pixels changed, and every visible pixel is a palette colour.
    fn assert_intact(f: &Fb) {
        let (w, stride) = (f.spec.width as usize * 4, f.spec.stride as usize);
        for y in 0..f.spec.height as usize {
            assert!(
                f.buf[y * stride + w..(y + 1) * stride]
                    .iter()
                    .all(|&b| b == PAD),
                "row {y} padding was written"
            );
            for x in 0..f.spec.width as usize {
                let o = y * stride + x * 4;
                let px = u32::from_le_bytes(f.buf[o..o + 4].try_into().unwrap());
                assert!(
                    PALETTE.contains(&px),
                    "pixel ({x},{y}) is {px:#x}, not a palette colour"
                );
            }
        }
        assert!(
            f.buf[frame_len(&f.spec)..].iter().all(|&b| b == PAD),
            "the guard was written"
        );
    }

    fn at(f: &Fb, x: i64, y: i64) -> u32 {
        let o = y as usize * f.spec.stride as usize + x as usize * 4;
        u32::from_le_bytes(f.buf[o..o + 4].try_into().unwrap())
    }

    /// The set of pixels not drawn in the background colour.
    fn lit(f: &Fb) -> Vec<(i64, i64)> {
        let mut v = Vec::new();
        for y in 0..i64::from(f.spec.height) {
            for x in 0..i64::from(f.spec.width) {
                if at(f, x, y) != PALETTE[0] {
                    v.push((x, y));
                }
            }
        }
        v
    }

    fn draw(f: &mut Fb, l: &DisplayList) -> Digest {
        render(l, &f.spec, &mut f.buf).unwrap()
    }

    fn xorshift(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    fn range(s: &mut u64, lo: i64, hi: i64) -> i64 {
        lo + (xorshift(s) % (hi - lo + 1) as u64) as i64
    }

    fn line_list(lines: &[(i32, i32, i32, i32)]) -> DisplayList {
        line_list_w(lines, 1)
    }

    fn line_list_w(lines: &[(i32, i32, i32, i32)], width: u8) -> DisplayList {
        let mut l = list_new(ListCaps {
            lines: lines.len(),
            ..big()
        })
        .unwrap();
        for &(x0, y0, x1, y1) in lines {
            push_line_w(&mut l, (x0, y0), (x1, y1), TEXT, 0, width).unwrap();
        }
        l
    }

    // REQ: OA-DSP-009
    #[test]
    fn a_clipped_line_is_exactly_the_part_of_the_whole_line_inside() {
        // Draw each line on a small frame, and on a frame with a 320 pixel margin on every side
        // where nothing is clipped; the small frame must equal the window of the large one.
        const M: i64 = 320;
        let mut s = 0x1234_5678_9ABC_DEF1_u64;
        let (w, h) = (40_i64, 30_i64);
        for round in 0..2500 {
            let mut p = [0_i64; 4];
            for v in &mut p {
                // Mostly outside, sometimes inside; sub-pixel positions.
                *v = range(&mut s, -(M - 2) * 16, (M - 2) * 16 + w * 16);
            }
            if round % 5 == 0 {
                p[0] = range(&mut s, 0, w * 16 - 1);
                p[1] = range(&mut s, 0, h * 16 - 1);
            }
            let width = if round % 4 == 3 { 2 } else { 1 };
            let small_list = line_list_w(
                &[(p[0] as i32, p[1] as i32, p[2] as i32, p[3] as i32)],
                width,
            );
            let mut small = fb(w as u32, h as u32, 3);
            rasterize(&small_list, &small.spec, &mut small.buf).unwrap();
            assert_intact(&small);
            let shift = (M * 16) as i32;
            let big_list = line_list_w(
                &[(
                    p[0] as i32 + shift,
                    p[1] as i32 + shift,
                    p[2] as i32 + shift,
                    p[3] as i32 + shift,
                )],
                width,
            );
            let mut large = fb((w + 2 * M) as u32, (h + 2 * M) as u32, 0);
            rasterize(&big_list, &large.spec, &mut large.buf).unwrap();
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(
                        at(&small, x, y),
                        at(&large, x + M, y + M),
                        "line {p:?} differs at ({x},{y})"
                    );
                }
            }
        }
    }

    // REQ: OA-DSP-009
    #[test]
    fn lines_outside_crossing_every_edge_and_on_the_corners() {
        let (w, h) = (64_i32, 48_i32);
        let px = |v: i32| v * 16;
        let case = |lines: &[(i32, i32, i32, i32)]| {
            let mut f = fb(w as u32, h as u32, 2);
            draw(&mut f, &line_list(lines));
            assert_intact(&f);
            lit(&f)
        };
        // Entirely outside, on every side and diagonal, near and very far.
        for (x0, y0, x1, y1) in [
            (-50, -50, -10, -5),
            (w + 5, 0, w + 90, h),
            (0, -9, w, -9),
            (0, h + 9, w, h + 9),
            (-30, 10, -30, 40),
            (w + 30, 10, w + 30, 40),
            (-400, 100, 100, -400),
            (-5000, -5000, -2000, -4000),
            (i32::MIN / 2, i32::MIN / 2, i32::MIN / 4, i32::MIN / 2),
            (i32::MAX, i32::MAX, i32::MAX - 100, i32::MAX - 7),
        ] {
            let l = if x0.abs() < 100_000
                && y0.abs() < 100_000
                && x1.abs() < 100_000
                && y1.abs() < 100_000
            {
                case(&[(px(x0), px(y0), px(x1), px(y1))])
            } else {
                case(&[(x0, y0, x1, y1)])
            };
            assert!(l.is_empty(), "({x0},{y0})-({x1},{y1}) drew {l:?}");
        }
        // Crossing each edge from inside and from outside to outside: something is drawn.
        for (x0, y0, x1, y1) in [
            (10, 10, -40, 10),
            (10, 10, w + 40, 12),
            (10, 10, 12, -40),
            (10, 10, 12, h + 40),
            (-20, 20, w + 20, 25),
            (30, -20, 32, h + 20),
            (-10, -10, w + 10, h + 10),
            (w + 10, -10, -10, h + 10),
        ] {
            let l = case(&[(px(x0), px(y0), px(x1), px(y1))]);
            assert!(
                l.len() >= 10,
                "({x0},{y0})-({x1},{y1}) drew only {} pixels",
                l.len()
            );
        }
        // On the corners: a line that ends exactly on a corner pixel lights it, and one that
        // passes diagonally through two opposite corners lights both.
        for (cx, cy) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            let dx = if cx == 0 { -1 } else { 1 };
            let dy = if cy == 0 { -1 } else { 1 };
            let far = 70;
            let l = case(&[(
                px(cx + dx * far) + 8,
                px(cy + dy * far) + 8,
                px(cx) + 8,
                px(cy) + 8,
            )]);
            assert!(
                l.contains(&(i64::from(cx), i64::from(cy))),
                "corner ({cx},{cy}) not lit"
            );
            assert!(l
                .iter()
                .all(|&(x, y)| x >= 0 && y >= 0 && x < i64::from(w) && y < i64::from(h)));
        }
        let l = case(&[(px(-1) + 8, px(-1) + 8, px(w) + 8, px(h) + 8)]);
        assert!(l.contains(&(0, 0)));
        // A point (a zero-length line) on each corner, and just outside.
        for (x, y, on) in [
            (0, 0, true),
            (w - 1, h - 1, true),
            (-1, 0, false),
            (w, h - 1, false),
        ] {
            let l = case(&[(px(x) + 3, px(y) + 3, px(x) + 3, px(y) + 3)]);
            assert_eq!(l.len(), usize::from(on), "point ({x},{y})");
        }
    }

    // REQ: OA-DSP-009
    #[test]
    fn a_line_is_the_same_whichever_end_comes_first() {
        let mut s = 99_u64;
        for _ in 0..500 {
            let p: Vec<i32> = (0..4).map(|_| range(&mut s, -3000, 3000) as i32).collect();
            let mut a = fb(50, 40, 0);
            let mut b = fb(50, 40, 0);
            let da = draw(&mut a, &line_list(&[(p[0], p[1], p[2], p[3])]));
            let db = draw(&mut b, &line_list(&[(p[2], p[3], p[0], p[1])]));
            assert_eq!(da, db, "{p:?}");
        }
    }

    // REQ: OA-DSP-009
    #[test]
    fn circles_clip_exactly_and_cost_nothing_for_huge_radii() {
        const M: i64 = 200;
        let mut s = 7_u64;
        let (w, h) = (48_i64, 36_i64);
        for _ in 0..300 {
            let cx = range(&mut s, -150 * 16, (w + 150) * 16) as i32;
            let cy = range(&mut s, -150 * 16, (h + 150) * 16) as i32;
            let r = range(&mut s, 0, 220 * 16) as i32;
            let mk = |dx: i32, dy: i32| {
                let mut l = list_new(big()).unwrap();
                push_circle(&mut l, (cx + dx, cy + dy), r, TEXT, 0).unwrap();
                l
            };
            let mut small = fb(w as u32, h as u32, 1);
            draw(&mut small, &mk(0, 0));
            assert_intact(&small);
            let mut large = fb((w + 2 * M) as u32, (h + 2 * M) as u32, 0);
            let shift = (M * 16) as i32;
            draw(&mut large, &mk(shift, shift));
            for y in 0..h {
                for x in 0..w {
                    assert_eq!(
                        at(&small, x, y),
                        at(&large, x + M, y + M),
                        "circle {cx},{cy},{r}"
                    );
                }
            }
        }
        // Huge radii: an arc crossing the frame, and circles that miss it entirely.
        let mut l = list_new(big()).unwrap();
        push_circle(
            &mut l,
            (24 * 16, 18 * 16 + i32::MAX / 4),
            i32::MAX / 4,
            TEXT,
            0,
        )
        .unwrap();
        push_circle(&mut l, (0, 0), i32::MAX, TEXT, 0).unwrap();
        push_circle(&mut l, (i32::MAX, i32::MAX), 16, TEXT, 0).unwrap();
        push_circle(&mut l, (i32::MIN, i32::MIN), i32::MAX, TEXT, 0).unwrap();
        let mut f = fb(48, 36, 0);
        draw(&mut f, &l);
        assert_intact(&f);
        assert!(!lit(&f).is_empty());
    }

    // REQ: OA-DSP-009
    #[test]
    fn rectangles_fill_pixels_whose_centres_are_inside_and_clip() {
        let mut l = list_new(big()).unwrap();
        push_rect(&mut l, (8 * 16, 3 * 16), (12 * 16, 5 * 16), TEXT, 0).unwrap();
        // Corners given in the other order, and half a pixel in: pixel centres decide.
        push_rect(
            &mut l,
            (20 * 16 + 8, 10 * 16 + 8),
            (15 * 16 + 8, 7 * 16 + 8),
            2,
            0,
        )
        .unwrap();
        // Far outside and covering the whole frame.
        push_rect(&mut l, (i32::MIN, i32::MIN), (-1, i32::MAX), 3, 0).unwrap();
        push_rect(&mut l, (-100, -100), (100, 100), 4, 0).unwrap();
        let mut f = fb(30, 20, 2);
        draw(&mut f, &l);
        assert_intact(&f);
        assert_eq!(at(&f, 8, 3), PALETTE[usize::from(TEXT)]);
        assert_eq!(at(&f, 11, 4), PALETTE[usize::from(TEXT)]);
        assert_ne!(at(&f, 12, 4), PALETTE[usize::from(TEXT)]);
        assert_ne!(at(&f, 8, 5), PALETTE[usize::from(TEXT)]);
        // x from 15.5 to 20.5 covers pixel centres 15.5.. so pixels 16 to 20; y 7.5 to 10.5.
        assert_eq!(at(&f, 16, 8), PALETTE[2]);
        assert_eq!(at(&f, 20, 10), PALETTE[2]);
        assert_ne!(at(&f, 15, 8), PALETTE[2]);
        assert_ne!(at(&f, 21, 8), PALETTE[2]);
        // The small covering rectangle (-100..100 px at 1/16 pixel is -6.25 to 6.25 pixels).
        assert_eq!(at(&f, 0, 0), PALETTE[4]);
        assert_eq!(at(&f, 5, 5), PALETTE[4]);
    }

    // REQ: OA-DSP-011
    #[test]
    fn random_primitives_including_extreme_coordinates_never_write_out_of_bounds_or_panic() {
        let words = [
            "",
            "A",
            "ORD",
            "AaZz09 .,/-+:()*#",
            "\u{2191}\u{2193}",
            "~\u{00e9}\u{1F600}",
            "NO PANIC AT ALL TODAY",
        ];
        let mut digests = Vec::new();
        for run in 0..2 {
            let mut s = 0xDEAD_BEEF_CAFE_F00D_u64;
            let mut all = Vec::new();
            for frame in 0..120 {
                let mut l = list_new(big()).unwrap();
                let coord = |s: &mut u64| -> i32 {
                    match xorshift(s) % 6 {
                        0 => i32::MIN,
                        1 => i32::MAX,
                        2 => range(s, -64, 64 * 16) as i32,
                        3 => range(s, -(1 << 20), 1 << 20) as i32,
                        _ => xorshift(s) as i32,
                    }
                };
                for _ in 0..30 {
                    let k = xorshift(&mut s);
                    let (colour, layer) = ((k % 10) as u8, ((k >> 8) % 16) as u8);
                    match (k >> 16) % 6 {
                        0 => {
                            let (a, b, c, d) =
                                (coord(&mut s), coord(&mut s), coord(&mut s), coord(&mut s));
                            push_line_w(
                                &mut l,
                                (a, b),
                                (c, d),
                                colour,
                                layer,
                                1 + (xorshift(&mut s) % 2) as u8,
                            )
                            .unwrap();
                        }
                        1 => {
                            let (a, b, c, d) =
                                (coord(&mut s), coord(&mut s), coord(&mut s), coord(&mut s));
                            push_rect(&mut l, (a, b), (c, d), colour, layer).unwrap();
                        }
                        2 => {
                            let (a, b) = (coord(&mut s), coord(&mut s));
                            let r = coord(&mut s).saturating_abs();
                            push_circle(&mut l, (a, b), r, colour, layer).unwrap();
                        }
                        3 => {
                            begin_polyline_w(
                                &mut l,
                                colour,
                                layer,
                                1 + (xorshift(&mut s) % 2) as u8,
                            )
                            .unwrap();
                            for _ in 0..(xorshift(&mut s) % 7) {
                                let (a, b) = (coord(&mut s), coord(&mut s));
                                push_vertex(&mut l, a, b).unwrap();
                            }
                        }
                        _ => {
                            let (a, b) = (coord(&mut s), coord(&mut s));
                            let size = (1 + xorshift(&mut s) % 255) as u8;
                            let align = (xorshift(&mut s) % 4) as u8;
                            let w = words[(xorshift(&mut s) % words.len() as u64) as usize];
                            push_text(&mut l, (a, b), size, align, colour, layer, w).unwrap();
                        }
                    }
                }
                let mut f = fb(37 + frame % 11, 23 + frame % 7, frame % 3);
                let d = draw(&mut f, &l);
                assert_intact(&f);
                all.extend_from_slice(&d);
            }
            digests.push(to_hex(&oa_sha256::sha256(&all)));
            let _ = run;
        }
        assert_eq!(digests[0], digests[1], "the sweep is not deterministic");
    }

    // REQ: OA-DSP-012
    #[test]
    fn small_scenes_render_to_pinned_hashes() {
        let h = |l: &DisplayList, w: u32, hh: u32| {
            let mut f = fb(w, hh, 0);
            let d = render(l, &f.spec, &mut f.buf).unwrap();
            assert_intact(&f);
            if let Some(dir) = std::env::var_os("OA_DISPLAY_DUMP") {
                let path = std::path::Path::new(&dir)
                    .join(format!("golden-{w}x{hh}-{}.ppm", to_hex(&d[..4])));
                let mut out = Vec::new();
                crate::ppm::write_ppm(&mut out, &f.spec, &f.buf).unwrap();
                std::fs::write(path, out).unwrap();
            }
            to_hex(&d)
        };
        // A fan of lines in sixteen directions, a rectangle, a circle and a polyline.
        let mut l = list_new(big()).unwrap();
        let (cx, cy) = (32 * 16, 24 * 16);
        for (i, (dx, dy)) in [
            (30, 0),
            (28, 11),
            (21, 21),
            (11, 28),
            (0, 30),
            (-11, 28),
            (-21, 21),
            (-28, 11),
            (-30, 0),
            (-28, -11),
            (-21, -21),
            (-11, -28),
            (0, -22),
            (11, -28),
            (21, -21),
            (28, -11),
        ]
        .into_iter()
        .enumerate()
        {
            push_line(
                &mut l,
                (cx, cy),
                (cx + dx * 16, cy + dy * 16),
                2 + (i % 3) as u8,
                1,
            )
            .unwrap();
        }
        push_rect(&mut l, (4 * 16, 4 * 16), (12 * 16, 9 * 16), 3, 0).unwrap();
        push_circle(&mut l, (cx, cy), 20 * 16, 5, 2).unwrap();
        begin_polyline(&mut l, 6, 2).unwrap();
        for (x, y) in [(2, 44), (10, 30), (20, 40), (30, 44), (50, 46), (62, 30)] {
            push_vertex(&mut l, x * 16 + 5, y * 16 + 9).unwrap();
        }
        assert_eq!(
            h(&l, 64, 48),
            "d99f0b146df464c1b513f260e91af2f762fc10b1ab3740115a8eab9358fa85c9"
        );
        // Text: every glyph class, three sizes, three alignments.
        let mut t = list_new(big()).unwrap();
        push_text(
            &mut t,
            (4 * 16, 4 * 16),
            12,
            ALIGN_LEFT,
            1,
            0,
            "ABCDEFGHIJKLM",
        )
        .unwrap();
        push_text(
            &mut t,
            (4 * 16, 22 * 16),
            12,
            ALIGN_LEFT,
            1,
            0,
            "NOPQRSTUVWXYZ",
        )
        .unwrap();
        push_text(
            &mut t,
            (4 * 16, 40 * 16),
            12,
            ALIGN_LEFT,
            1,
            0,
            "0123456789",
        )
        .unwrap();
        push_text(
            &mut t,
            (4 * 16, 58 * 16),
            12,
            ALIGN_LEFT,
            5,
            0,
            "O0 I1 S5 B8 Z2",
        )
        .unwrap();
        push_text(
            &mut t,
            (4 * 16, 76 * 16),
            12,
            ALIGN_LEFT,
            6,
            0,
            ".,/-+:()*#\u{2191}\u{2193}~",
        )
        .unwrap();
        push_text(
            &mut t,
            (100 * 16, 100 * 16),
            18,
            ALIGN_CENTRE,
            2,
            0,
            "CENTRE",
        )
        .unwrap();
        push_text(
            &mut t,
            (196 * 16, 128 * 16),
            24,
            ALIGN_RIGHT,
            3,
            0,
            "RIGHT 41",
        )
        .unwrap();
        assert_eq!(
            h(&t, 200, 160),
            "19a1ed76f4ac3e1c556b902bb206b0bb24cec7becf35b79573ad7a519ba88e88"
        );
        // Layers: a later layer covers an earlier one whatever the push order; clipped shapes.
        let mut c = list_new(big()).unwrap();
        push_rect(&mut c, (8 * 16, 8 * 16), (40 * 16, 40 * 16), 2, 3).unwrap();
        push_rect(&mut c, (0, 0), (30 * 16, 30 * 16), 3, 1).unwrap();
        push_line(&mut c, (-20 * 16, -20 * 16), (70 * 16, 60 * 16), 1, 2).unwrap();
        push_circle(&mut c, (50 * 16, 10 * 16), 25 * 16, 5, 4).unwrap();
        push_text(&mut c, (-8 * 16, 20 * 16), 12, ALIGN_LEFT, 1, 5, "CLIPPED").unwrap();
        assert_eq!(
            h(&c, 64, 48),
            "3ab022af6882a1ec1e8676bc9ebda7a2e17cbec415b63fa732b77729da47d9ed"
        );
    }

    // REQ: OA-DSP-010
    #[test]
    fn the_picture_depends_only_on_the_list_not_on_what_the_buffer_held() {
        let mut l = list_new(big()).unwrap();
        push_text(&mut l, (16, 16), 12, ALIGN_LEFT, 1, 2, "DETERMINISM 0123").unwrap();
        push_line(&mut l, (0, 0), (60 * 16, 30 * 16), 3, 1).unwrap();
        push_circle(&mut l, (30 * 16, 15 * 16), 12 * 16, 4, 0).unwrap();
        let mut want: Option<Digest> = None;
        let mut s = 5_u64;
        for fill in [0x00_u8, 0xFF, 0x5A, 0xAB] {
            for stride_extra in [0, 5] {
                let mut f = fb(64, 40, stride_extra);
                f.buf.iter_mut().enumerate().for_each(|(i, b)| {
                    *b = if fill == 0xAB {
                        xorshift(&mut s) as u8
                    } else {
                        fill ^ (i as u8 & 1)
                    }
                });
                let d = rasterize(&l, &f.spec, &mut f.buf)
                    .and_then(|()| frame_digest(&f.spec, &f.buf))
                    .unwrap();
                assert_eq!(
                    *want.get_or_insert(d),
                    d,
                    "fill {fill:#x}, extra {stride_extra}"
                );
            }
        }
    }

    // A dashed polyline is 8 pixels on and 6 off, the pattern running on across a vertex and
    // never started again; a segment far longer than the frame costs no more than one that fits.
    // REQ: OA-DSP-017
    #[test]
    fn a_dashed_polyline_is_eight_pixels_on_and_six_off_across_vertices() {
        let row = |l: &DisplayList| {
            let mut f = fb(112, 8, 0);
            rasterize(l, &f.spec, &mut f.buf).unwrap();
            (0..112)
                .map(|x| {
                    let o = (4 * 112 + x) * 4;
                    f.buf[o..o + 4] != PALETTE[0].to_le_bytes()
                })
                .collect::<Vec<bool>>()
        };
        let mut l = list_new(big()).unwrap();
        begin_polyline_dashed(&mut l, TEXT, 0, 1).unwrap();
        // A vertex in the middle of a dash and a second one in the middle of a gap.
        for x in [0, 4, 11, 112] {
            push_vertex(&mut l, x * 16, 4 * 16).unwrap();
        }
        let lit = row(&l);
        for (x, on) in lit.iter().enumerate() {
            assert_eq!(*on, x % 14 < 8, "pixel {x}");
        }
        // The same dashes however far the last vertex lies off the frame.
        let mut far = list_new(big()).unwrap();
        begin_polyline_dashed(&mut far, TEXT, 0, 1).unwrap();
        push_vertex(&mut far, 0, 4 * 16).unwrap();
        push_vertex(&mut far, 2_000_000_000, 4 * 16).unwrap();
        assert_eq!(row(&far), lit);
        // Only the dashed flag is accepted beside a width of 1 or 2.
        l.polylines.width[0] = WIDTH_DASHED | 3;
        let mut f = fb(8, 8, 0);
        assert!(rasterize(&l, &f.spec, &mut f.buf).is_err());
    }

    fn dashes(w: i64, h: i64, pts: &[(i32, i32)]) -> Vec<((i64, i64), (i64, i64))> {
        let (xs, ys): (Vec<i32>, Vec<i32>) = pts.iter().copied().unzip();
        let mut out = Vec::new();
        for_each_dash(w, h, &xs, &ys, |p, q| out.push((p, q)));
        out
    }

    /// The lit pixels, row by row, of one polyline of colour TEXT on a `w` by `h` frame.
    fn lit_pixels(pts: &[(i32, i32)], width: u8, dashed: bool, w: u32, h: u32) -> Vec<(u32, u32)> {
        let mut l = list_new(big()).unwrap();
        if dashed {
            begin_polyline_dashed(&mut l, TEXT, 0, width).unwrap();
        } else {
            begin_polyline_w(&mut l, TEXT, 0, width).unwrap();
        }
        for (x, y) in pts {
            push_vertex(&mut l, *x, *y).unwrap();
        }
        let mut f = fb(w, h, 0);
        rasterize(&l, &f.spec, &mut f.buf).unwrap();
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                if f.buf[o..o + 4] != PALETTE[0].to_le_bytes() {
                    out.push((x, y));
                }
            }
        }
        out
    }

    // REQ: OA-DSP-017
    #[test]
    fn fractions_compare_by_cross_multiplication() {
        assert!(frac_lt((1, 2), (3, 4))); // 1 * 4 < 3 * 2
        assert!(!frac_lt((3, 4), (1, 2)));
        assert!(!frac_lt((1, 2), (2, 4))); // equal
        assert!(!frac_lt((2, 4), (1, 2)));
        assert!(frac_lt((-1, 3), (1, 5))); // a negative fraction
        assert!(!frac_lt((5, 7), (5, 7)));
        assert!(frac_lt((0, 1), (1, 1000)));
    }

    // The canvas is 100 by 100 pixels, so the box is -16 to 1616 in 1/16 pixel on both axes.
    // REQ: OA-DSP-017
    #[test]
    fn the_visible_span_is_exact_inside_partly_outside_and_at_every_edge() {
        let span = |a, b| visible_span(100, 100, a, b);
        // Wholly inside: all of it.
        assert_eq!(span((0, 0), (640, 0)), Some(((0, 1), (1, 1))));
        // Starts 320 left of the box edge at -16: the edge is 304 of 640 along.
        assert_eq!(span((-320, 0), (320, 0)), Some(((304, 640), (1, 1))));
        assert_eq!(span((0, -320), (0, 320)), Some(((304, 640), (1, 1))));
        // Ends past the right edge 1616 after 116 of 700.
        assert_eq!(span((1500, 0), (2200, 0)), Some(((0, 1), (116, 700))));
        assert_eq!(span((0, 1500), (0, 2200)), Some(((0, 1), (116, 700))));
        // A segment ending exactly on both box edges: all of it. One past each end: both clipped.
        assert_eq!(span((-16, 0), (1616, 0)), Some(((0, 1), (1, 1))));
        assert_eq!(span((-100, 5), (1700, 5)), Some(((84, 1800), (1716, 1800))));
        // Entirely outside on each side.
        assert_eq!(span((2000, 0), (2600, 0)), None);
        assert_eq!(span((-900, 0), (-300, 0)), None);
        assert_eq!(span((0, 2000), (0, 2600)), None);
        assert_eq!(span((0, -900), (0, -300)), None);
        // Touching the edge at one point still counts, one 1/16 pixel short does not.
        assert_eq!(span((1616, 0), (2200, 0)), Some(((0, 1), (0, 584))));
        assert_eq!(span((1617, 0), (2200, 0)), None);
        assert_eq!(span((-600, 0), (-16, 0)), Some(((584, 584), (1, 1))));
        assert_eq!(span((-600, 0), (-17, 0)), None);
        assert_eq!(span((0, 1616), (0, 2200)), Some(((0, 1), (0, 584))));
        assert_eq!(span((0, 1617), (0, 2200)), None);
        assert_eq!(span((0, -600), (0, -16)), Some(((584, 584), (1, 1))));
        assert_eq!(span((0, -600), (0, -17)), None);
        // A segment parallel to an axis outside the box on the other axis: -16 is in, -17 out.
        assert_eq!(span((0, -16), (100, -16)), Some(((0, 1), (1, 1))));
        assert_eq!(span((0, -17), (100, -17)), None);
        assert_eq!(span((-16, 0), (-16, 100)), Some(((0, 1), (1, 1))));
        assert_eq!(span((-17, 0), (-17, 100)), None);
        assert_eq!(span((1616, 0), (1616, 100)), Some(((0, 1), (1, 1))));
        assert_eq!(span((1617, 0), (1617, 100)), None);
        assert_eq!(span((0, 1616), (100, 1616)), Some(((0, 1), (1, 1))));
        assert_eq!(span((0, 1617), (100, 1617)), None);
        // Backwards along the segment gives the mirrored span.
        assert_eq!(span((320, 0), (-320, 0)), Some(((0, 1), (336, 640))));
    }

    // Dash end points worked out by hand: a dash is 112 long (1/16 pixel) every 224, along the
    // segment of length len, and the end points are rounded to nearest, half up.
    // REQ: OA-DSP-017
    #[test]
    fn dash_end_points_are_exact_on_every_kind_of_segment() {
        // Horizontal, 640 long: dashes at 0, 224 and 448 (the next, 672, is past the end).
        assert_eq!(
            dashes(100, 100, &[(0, 0), (640, 0)]),
            vec![
                ((0, 0), (112, 0)),
                ((224, 0), (336, 0)),
                ((448, 0), (560, 0))
            ]
        );
        // The same segment ending exactly where a dash starts, 672, gets that dash as a point.
        assert_eq!(
            dashes(100, 100, &[(0, 0), (672, 0)]).last(),
            Some(&((672, 0), (672, 0)))
        );
        assert_eq!(
            dashes(100, 100, &[(0, 0), (671, 0)]).last(),
            Some(&((448, 0), (560, 0)))
        );
        // Vertical, 480 long: the last dash 448 to 480 is cut to the segment's end.
        assert_eq!(
            dashes(100, 100, &[(32, 0), (32, 480)]),
            vec![
                ((32, 0), (32, 112)),
                ((32, 224), (32, 336)),
                ((32, 448), (32, 480))
            ]
        );
        // 45 degrees, (0,0) to (336,336): length isqrt(225792) = 475. A distance d is at
        // (336 d + 237) / 475 on each axis: 112 is 79, 224 is 158, 336 is 238, 448 is 317.
        assert_eq!(
            dashes(100, 100, &[(0, 0), (336, 336)]),
            vec![
                ((0, 0), (79, 79)),
                ((158, 158), (238, 238)),
                ((317, 317), (336, 336))
            ]
        );
        // A shallow slope 384 across and 112 down (length 400): x is (384 d + 200) / 400 and y
        // is (112 d + 200) / 400, so d = 112 is (108, 31), 224 is (215, 63), 336 is (323, 94).
        assert_eq!(
            dashes(100, 100, &[(0, 0), (384, 112)]),
            vec![((0, 0), (108, 31)), ((215, 63), (323, 94))]
        );
        // The same segment backwards rounds half up on the negative side: floor division.
        // d = 112 is (384 - 108 - 1, 112 - 31 - 0)? x: floor((-384 * 112 + 200) / 400) = -108,
        // y: floor((-112 * 112 + 200) / 400) = -31, so (276, 81); the second dash is 224 to 336.
        let back = dashes(100, 100, &[(384, 112), (0, 0)]);
        assert_eq!(back[0], ((384, 112), (276, 81)));
        assert_eq!(back.len(), 2);
        // A corner: the first leg is 160 long (one dash, 0 to 112, then 48 of gap); the second leg
        // starts 160 into the pattern, so its dash 224 begins 64 into the leg and the 112 long
        // dash before it is already past (it ended at 112 in the first leg).
        assert_eq!(
            dashes(100, 100, &[(0, 0), (160, 0), (160, 160)]),
            vec![((0, 0), (112, 0)), ((160, 64), (160, 160))]
        );
        // A corner in the middle of a dash: a first leg of 80 starts a dash that continues
        // 32 into the second leg (dash length 112, 80 used).
        assert_eq!(
            dashes(100, 100, &[(0, 0), (80, 0), (80, 160)]),
            vec![
                ((0, 0), (80, 0)),
                ((80, 0), (80, 32)),
                ((80, 144), (80, 160))
            ]
        );
        // Partly outside on the left: only the dashes from the one holding the first visible
        // point on, here distance 304, so the dash 224 to 336 first.
        assert_eq!(
            dashes(100, 100, &[(-320, 0), (320, 0)]),
            vec![((-96, 0), (16, 0)), ((128, 0), (240, 0))]
        );
        // A short leg then a slanted one whose visible part ends at 116 / 300 of its length 500,
        // distance 193 and a third: the first leg of 30 puts the dash at period 1 at distance
        // 224 - 30 = 194 of the second leg, one past the end of the visible part but taken
        // (the bound is the floor plus one). Its start is at (300 * 194 + 250) / 500 = 116 and
        // (400 * 194 + 250) / 500 = 155 from (1500, 0).
        let slant = dashes(100, 100, &[(1500, -30), (1500, 0), (1800, 400)]);
        assert_eq!(slant.len(), 3);
        assert_eq!(slant[0], ((1500, -30), (1500, 0)));
        assert_eq!(slant[1], ((1500, 0), (1549, 66)));
        assert_eq!(slant[2].0, (1616, 155));
        // Partly outside on the right: one dash, 0 to 112, then the box ends at 116.
        assert_eq!(
            dashes(100, 100, &[(1500, 0), (2200, 0)]),
            vec![((1500, 0), (1612, 0))]
        );
        // Entirely outside draws nothing, but the pattern still advances by its length: the
        // first leg is 600 long, so the second starts 600 mod 224 = 152 into a period. The
        // second runs 2600 back to 0 and enters the box at distance 984 (x = 1616). Its first
        // dash is the one starting at period 5, distance 5 * 224 - 152 = 968, ending 1080:
        // x = 2600 - 968 = 1632 to 2600 - 1080 = 1520. The dash before it ends at 856, outside.
        assert_eq!(dashes(100, 100, &[(2000, 0), (2600, 0)]), vec![]);
        assert_eq!(
            dashes(100, 100, &[(2000, 0), (2600, 0), (0, 0)]).first(),
            Some(&((1632, 0), (1520, 0)))
        );
        // One vertex is one point, a repeated vertex adds nothing.
        assert_eq!(dashes(100, 100, &[(48, 48)]), vec![((48, 48), (48, 48))]);
        assert_eq!(
            dashes(100, 100, &[(0, 0), (0, 0), (112, 0)]),
            vec![((0, 0), (112, 0))]
        );
    }

    // A segment millions of pixels long is still a handful of dashes: the loop is a range fixed
    // by the visible length, so a wrong step cannot make it run on.
    // REQ: OA-DSP-017
    #[test]
    fn the_dash_count_is_bounded_by_the_visible_length() {
        let far = dashes(100, 100, &[(-2_000_000_000, 40), (2_000_000_000, 40)]);
        // The box is 1632 wide (1/16 pixel) and a period is 224: at most 1632 / 224 + 2 dashes.
        assert!(far.len() <= 9, "{} dashes", far.len());
        assert!(far.len() >= 7);
        // The ceiling for a 100 by 100 frame: 202 * 16 / 224 + 3 = 17, and a 1 by 1 one: 4 * 16 / 224 + 3.
        assert_eq!(max_dashes(100, 100), 17);
        assert_eq!(max_dashes(1, 1), 3);
        assert_eq!(max_dashes(0, 0), 3);
        assert!(max_dashes(i64::MAX, i64::MAX) > 0);
        let all = dashes(100, 100, &[(0, 0), (1600, 0)]);
        assert_eq!(all.len(), 8); // starts 0, 224, ..., 1568
    }

    // REQ: OA-DSP-017
    #[test]
    fn dashed_polylines_light_exactly_the_dash_pixels_at_both_widths() {
        let run = |a: u32, b: u32| (a..=b).collect::<Vec<u32>>();
        let on: Vec<u32> = [run(0, 7), run(14, 21), run(28, 35)].concat();
        // Horizontal, one pixel wide, along row 2 of a 48 by 6 frame; pixel 40 is the end.
        let row = lit_pixels(&[(0, 32), (640, 32)], 1, true, 48, 6);
        assert_eq!(row, on.iter().map(|x| (*x, 2)).collect::<Vec<_>>());
        // Two pixels wide: the copy one row down.
        let thick = lit_pixels(&[(0, 32), (640, 32)], 2, true, 48, 6);
        let want: Vec<(u32, u32)> = [2, 3]
            .iter()
            .flat_map(|y| on.iter().map(move |x| (*x, *y)))
            .collect();
        assert_eq!(thick, want);
        // The same polyline solid lights every pixel from 0 to 40.
        let solid = lit_pixels(&[(0, 32), (640, 32)], 1, false, 48, 6);
        assert_eq!(solid, (0..=40).map(|x| (x, 2)).collect::<Vec<_>>());
        // Vertical down column 2 of a 6 by 32 frame: rows 0 to 7, 14 to 21, and 28 to 30.
        let col = lit_pixels(&[(32, 0), (32, 480)], 1, true, 6, 32);
        let rows: Vec<u32> = [run(0, 7), run(14, 21), run(28, 30)].concat();
        assert_eq!(col, rows.iter().map(|y| (2, *y)).collect::<Vec<_>>());
        // 45 degrees: a pixel is x >> 4, so the end points 0, 79, 158, 238, 317 and 336 are
        // pixels 0, 4, 9, 14, 19 and 21: the diagonal (i, i) for i 0 to 4, 9 to 14 and 19 to 21.
        let diag = lit_pixels(&[(0, 0), (336, 336)], 1, true, 24, 24);
        let ids: Vec<u32> = [run(0, 4), run(9, 14), run(19, 21)].concat();
        assert_eq!(diag, ids.iter().map(|i| (*i, *i)).collect::<Vec<_>>());
        // Across a corner the pattern carries on: the leg down starts 160 into the pattern, so
        // its lit rows are 4 to 10 (pixels 64 to 160 over 16), then the rest of the dash.
        let corner = lit_pixels(&[(0, 0), (160, 0), (160, 160)], 1, true, 16, 16);
        let mut want: Vec<(u32, u32)> = (0..=7).map(|x| (x, 0)).collect();
        want.extend((4..=10).map(|y| (10, y)));
        want.sort_by_key(|(x, y)| (*y, *x));
        assert_eq!(corner, want);
    }

    // REQ: OA-DSP-024
    #[test]
    fn a_two_pixel_line_is_the_line_and_its_copy_one_pixel_along_the_minor_axis() {
        let mut s = 31_u64;
        for _ in 0..400 {
            let p: Vec<i32> = (0..4).map(|_| range(&mut s, 0, 60 * 16) as i32).collect();
            let mut one = fb(64, 64, 0);
            let mut two = fb(64, 64, 0);
            draw(&mut one, &line_list(&[(p[0], p[1], p[2], p[3])]));
            draw(&mut two, &line_list_w(&[(p[0], p[1], p[2], p[3])], 2));
            assert_intact(&two);
            let shallow = (p[2] - p[0]).abs() >= (p[3] - p[1]).abs();
            let (ox, oy) = if shallow { (0, 1) } else { (1, 0) };
            let base = lit(&one);
            // Exactly the base pixels and the base pixels moved by one, inside the frame.
            let mut want: Vec<(i64, i64)> = base
                .iter()
                .flat_map(|&(x, y)| [(x, y), (x + ox, y + oy)])
                .filter(|&(x, y)| x < 64 && y < 64)
                .collect();
            want.sort_unstable();
            want.dedup();
            let mut got = lit(&two);
            got.sort_unstable();
            assert_eq!(got, want, "{p:?}");
        }
        // Axis-aligned lines are exactly two pixels thick.
        let mut f = fb(40, 40, 0);
        draw(
            &mut f,
            &line_list_w(&[(5 * 16, 10 * 16, 25 * 16, 10 * 16)], 2),
        );
        assert_eq!(lit(&f).len(), 2 * 21);
        let mut f = fb(40, 40, 0);
        draw(
            &mut f,
            &line_list_w(&[(10 * 16, 5 * 16, 10 * 16, 25 * 16)], 2),
        );
        assert_eq!(lit(&f).len(), 2 * 21);
    }

    // REQ: OA-DSP-024
    #[test]
    fn two_pixel_polylines_and_goldens_and_refused_widths() {
        let mut l = list_new(big()).unwrap();
        begin_polyline_w(&mut l, 2, 1, 2).unwrap();
        for (x, y) in [(3, 3), (30, 8), (50, 40), (10, 44), (3, 3)] {
            push_vertex(&mut l, x * 16 + 3, y * 16 + 11).unwrap();
        }
        for (i, (dx, dy)) in [
            (28, 0),
            (20, 20),
            (0, 28),
            (-20, 20),
            (-28, 0),
            (-20, -20),
            (0, -28),
            (20, -20),
            (28, 9),
            (9, 28),
            (-9, 28),
            (-28, 9),
        ]
        .into_iter()
        .enumerate()
        {
            push_line_w(
                &mut l,
                (32 * 16, 24 * 16),
                ((32 + dx) * 16 + 7, (24 + dy) * 16 + 5),
                3 + (i % 2) as u8,
                2,
                2,
            )
            .unwrap();
        }
        let mut f = fb(64, 48, 0);
        let d = draw(&mut f, &l);
        assert_intact(&f);
        assert_eq!(
            to_hex(&d),
            "6a2fd8afa2d25b65acc266f5a908bbb85710ad7e4586452b9cc65a5697754948"
        );
        // A width other than 1 or 2 is refused when pushed and when found in a list.
        let mut bad = list_new(big()).unwrap();
        assert_eq!(
            push_line_w(&mut bad, (0, 0), (1, 1), 1, 0, 3),
            Err(DisplayError::BadWidth(3))
        );
        assert_eq!(
            push_line_w(&mut bad, (0, 0), (1, 1), 1, 0, 0),
            Err(DisplayError::BadWidth(0))
        );
        let mut bad = list_new(big()).unwrap();
        begin_polyline_w(&mut bad, 1, 0, 2).unwrap();
        bad.polylines.width[0] = 9;
        assert!(matches!(
            render(&bad, &f.spec, &mut f.buf),
            Err(RenderError::BadList(_))
        ));
    }

    // REQ: OA-DSP-012
    #[test]
    fn layers_draw_in_ascending_order_whatever_the_push_order() {
        let mut l = list_new(big()).unwrap();
        push_rect(&mut l, (0, 0), (10 * 16, 10 * 16), 2, 5).unwrap();
        push_rect(&mut l, (0, 0), (10 * 16, 10 * 16), 3, 1).unwrap();
        let mut f = fb(12, 12, 0);
        draw(&mut f, &l);
        assert_eq!(at(&f, 5, 5), PALETTE[2]);
    }

    // REQ: OA-DSP-013
    #[test]
    fn the_frame_hash_ignores_stride_and_changes_with_any_pixel() {
        let mut l = list_new(big()).unwrap();
        push_text(&mut l, (16, 16), 12, ALIGN_LEFT, 1, 0, "HASH").unwrap();
        push_circle(&mut l, (20 * 16, 20 * 16), 8 * 16, 4, 0).unwrap();
        let mut a = fb(48, 32, 0);
        let mut b = fb(48, 32, 9);
        let da = draw(&mut a, &l);
        let db = draw(&mut b, &l);
        assert_eq!(da, db);
        assert_eq!(frame_digest(&a.spec, &a.buf).unwrap(), da);
        // The digest is over exactly the visible bytes.
        let mut raw = Vec::new();
        for row in a.buf.chunks_exact(a.spec.stride as usize).take(32) {
            raw.extend_from_slice(&row[..48 * 4]);
        }
        assert_eq!(oa_sha256::sha256(&raw), da);
        // One changed pixel, one changed byte of the unused fourth byte: both change it.
        a.buf[5 * 4 * 48 + 7 * 4 + 1] ^= 1;
        assert_ne!(frame_digest(&a.spec, &a.buf).unwrap(), da);
    }

    // REQ: OA-DSP-013
    #[test]
    fn unusable_frames_are_refused() {
        let l = list_new(big()).unwrap();
        let ok = FrameSpec {
            width: 8,
            height: 8,
            stride: 32,
        };
        let mut buf = vec![0u8; 256];
        assert!(rasterize(&l, &ok, &mut buf).is_ok());
        for spec in [
            FrameSpec { width: 0, ..ok },
            FrameSpec { height: 0, ..ok },
            FrameSpec { stride: 28, ..ok },
            FrameSpec { stride: 34, ..ok },
            FrameSpec {
                width: 100_000,
                stride: 400_000,
                ..ok
            },
        ] {
            assert!(
                matches!(
                    rasterize(&l, &spec, &mut buf),
                    Err(RenderError::BadFrame(_))
                ),
                "{spec:?}"
            );
        }
        assert!(matches!(
            rasterize(&l, &ok, &mut buf[..255]),
            Err(RenderError::BadFrame(_))
        ));
    }

    // REQ: OA-DSP-014
    #[test]
    fn a_faulted_or_inconsistent_list_is_refused_and_the_buffer_left_alone() {
        let mut f = fb(16, 16, 0);
        let mut l = list_new(ListCaps { lines: 1, ..big() }).unwrap();
        push_line(&mut l, (0, 0), (100, 100), 1, 0).unwrap();
        assert!(push_line(&mut l, (0, 0), (100, 100), 1, 0).is_err());
        assert_eq!(
            render(&l, &f.spec, &mut f.buf),
            Err(RenderError::FaultedList)
        );
        assert!(
            f.buf.iter().all(|&b| b == PAD),
            "a refused frame wrote pixels"
        );
        // Public columns edited by hand are validated, not trusted.
        let mut bad = list_new(big()).unwrap();
        push_line(&mut bad, (0, 0), (1, 1), 1, 0).unwrap();
        bad.lines.colour[0] = 200;
        assert!(matches!(
            render(&bad, &f.spec, &mut f.buf),
            Err(RenderError::BadList(_))
        ));
        let mut bad = list_new(big()).unwrap();
        push_line(&mut bad, (0, 0), (1, 1), 1, 0).unwrap();
        bad.lines.x1.pop();
        assert!(matches!(
            render(&bad, &f.spec, &mut f.buf),
            Err(RenderError::BadList(_))
        ));
        let mut bad = list_new(big()).unwrap();
        begin_polyline(&mut bad, 1, 0).unwrap();
        bad.polylines.len[0] = 5;
        assert!(matches!(
            render(&bad, &f.spec, &mut f.buf),
            Err(RenderError::BadList(_))
        ));
        let mut bad = list_new(big()).unwrap();
        push_text(&mut bad, (0, 0), 12, 0, 1, 0, "\u{2191}").unwrap();
        bad.texts.len[0] = 1;
        assert!(matches!(
            render(&bad, &f.spec, &mut f.buf),
            Err(RenderError::BadList(_))
        ));
        let mut bad = list_new(big()).unwrap();
        push_circle(&mut bad, (0, 0), 5, 1, 0).unwrap();
        bad.circles.r[0] = -1;
        assert!(matches!(
            render(&bad, &f.spec, &mut f.buf),
            Err(RenderError::BadList(_))
        ));
        assert!(f.buf.iter().all(|&b| b == PAD));
    }

    // REQ: OA-DSP-015
    #[test]
    fn text_is_anchored_by_its_alignment_and_unknown_characters_show_a_box() {
        let extent = |align: u8, s: &str| {
            let mut l = list_new(big()).unwrap();
            push_text(&mut l, (100 * 16, 20 * 16), 12, align, 1, 0, s).unwrap();
            let mut f = fb(200, 40, 0);
            draw(&mut f, &l);
            let px = lit(&f);
            let xs = (
                px.iter().map(|p| p.0).min().unwrap(),
                px.iter().map(|p| p.0).max().unwrap(),
            );
            let ys = (
                px.iter().map(|p| p.1).min().unwrap(),
                px.iter().map(|p| p.1).max().unwrap(),
            );
            (xs, ys)
        };
        let (left, ys) = extent(ALIGN_LEFT, "AB");
        let (centre, _) = extent(ALIGN_CENTRE, "AB");
        let (right, _) = extent(ALIGN_RIGHT, "AB");
        assert_eq!(left.0, 100);
        // "AB" is 10 units wide at 2 pixels a unit: 20 pixels, and 12 pixels tall from the anchor.
        assert_eq!(left.1 - left.0, 20);
        assert_eq!(centre.0, 90);
        assert_eq!(right.1, 100);
        assert_eq!((ys.0, ys.1), (20, 32));
        // An unknown character is drawn as the crossed box, not skipped.
        let (xs, _) = extent(ALIGN_LEFT, "~");
        assert_eq!(xs.1 - xs.0, 8);
    }

    // REQ: OA-DSP-053
    #[test]
    fn render_work_limit_is_exact_and_one_above_is_refused() {
        assert!(check_charge(MAX_RENDER_WORK).is_ok());
        assert!(matches!(
            check_charge(MAX_RENDER_WORK + 1),
            Err(RenderError::WorkLimit { requested, limit })
                if requested == MAX_RENDER_WORK + 1 && limit == MAX_RENDER_WORK
        ));
        assert_eq!(MAX_RENDER_WORK, 1 << 34);
    }

    // The charge for rectangles is the pixels each can write in the frame, as `fill_rect` clips
    // it: a marker is its own area, the part off the frame is not charged, a frame-sized one is
    // the frame, and a reversed pair of corners is the same rectangle.
    // Derivation: corners are in 1/16 pixel and a pixel is filled by `(v + 8) >> 4`, so (10, 10)
    // to (26, 26) is from pixel 1 to pixel 2 on each axis, which is one pixel, and (0, 0) to
    // (256, 256) is 16 by 16.
    // REQ: OA-DSP-053
    #[test]
    fn rectangles_are_charged_the_pixels_they_cover_in_the_frame() {
        let spec = FrameSpec {
            width: 100,
            height: 50,
            stride: 400,
        };
        let charge = |rects: &[(i32, i32, i32, i32)]| {
            let mut l = list_new(big()).unwrap();
            for &(x0, y0, x1, y1) in rects {
                push_rect(&mut l, (x0, y0), (x1, y1), 1, 0).unwrap();
            }
            rect_pixels(&l, &spec)
        };
        assert_eq!(charge(&[]), 0);
        assert_eq!(charge(&[(0, 0, 256, 256)]), 16 * 16);
        assert_eq!(charge(&[(256, 256, 0, 0)]), 16 * 16);
        assert_eq!(charge(&[(10, 10, 26, 26)]), 1);
        assert_eq!(charge(&[(0, 0, 100 * 16, 50 * 16)]), 100 * 50);
        // Past the frame on every side is clipped to it, and wholly off the frame is nothing.
        assert_eq!(charge(&[(-5000, -5000, 5000 * 16, 5000 * 16)]), 100 * 50);
        assert_eq!(charge(&[(2000 * 16, 0, 2100 * 16, 256)]), 0);
        assert_eq!(charge(&[(0, -256, 256, 0)]), 0);
        assert_eq!(charge(&[(98 * 16, 48 * 16, 110 * 16, 60 * 16)]), 4);
        // Rectangles add, and a thousand markers are far under the frame's charge each.
        assert_eq!(charge(&[(0, 0, 256, 256), (0, 0, 256, 256)]), 2 * 256);
        let markers: Vec<_> = (0..60).map(|i| (i * 16, 0, i * 16 + 256, 256)).collect();
        assert_eq!(charge(&markers), 60 * 256);
    }

    // A table whose columns differ in length is charged what the shortest holds, plus the whole
    // frame for each row beyond it (the longest column less the shortest).
    // Derivation: the frame is 100 x 50 = 5,000 pixels; one 16 x 16 rectangle is 256.
    // REQ: OA-DSP-053
    #[test]
    fn a_table_with_columns_of_different_lengths_is_charged_the_frame_for_each_extra_row() {
        let spec = FrameSpec {
            width: 100,
            height: 50,
            stride: 400,
        };
        let mut l = list_new(big()).unwrap();
        push_rect(&mut l, (0, 0), (256, 256), 1, 0).unwrap();
        assert_eq!(rect_pixels(&l, &spec), 256);
        l.rects.x0.push(0);
        assert_eq!(rect_pixels(&l, &spec), 256 + 5_000);
        l.rects.x0.push(0);
        assert_eq!(rect_pixels(&l, &spec), 256 + 2 * 5_000);
        // The longest of the four counts, whichever column it is.
        l.rects.y1.extend([0, 0, 0]);
        assert_eq!(rect_pixels(&l, &spec), 256 + 3 * 5_000);
        l.rects.y0.extend([0, 0, 0, 0]);
        assert_eq!(rect_pixels(&l, &spec), 256 + 4 * 5_000);
        l.rects.x1.extend([0, 0, 0, 0, 0]);
        // Once the shortest column is longer the difference is smaller: 3 shared rows, 3 beyond.
        assert_eq!(rect_pixels(&l, &spec), 256 + 3 * 5_000);
    }

    // A rectangle that is a line (one side without extent) or lies off the frame on one axis only
    // adds nothing, and one beside a drawn rectangle changes nothing.
    // REQ: OA-DSP-053
    #[test]
    fn a_rectangle_without_area_in_the_frame_adds_nothing() {
        let spec = FrameSpec {
            width: 100,
            height: 50,
            stride: 400,
        };
        let charge = |rects: &[(i32, i32, i32, i32)]| {
            let mut l = list_new(big()).unwrap();
            for &(x0, y0, x1, y1) in rects {
                push_rect(&mut l, (x0, y0), (x1, y1), 1, 0).unwrap();
            }
            rect_pixels(&l, &spec)
        };
        // No width, no height, off to the left or above with the other axis in the frame, and
        // below or right of the frame.
        assert_eq!(charge(&[(160, 0, 160, 800)]), 0);
        assert_eq!(charge(&[(0, 160, 1600, 160)]), 0);
        assert_eq!(charge(&[(-3200, 0, -1600, 800)]), 0);
        assert_eq!(charge(&[(0, -3200, 1600, -1600)]), 0);
        assert_eq!(
            charge(&[
                (0, 0, 256, 256),
                (0, 160, 1600, 160),
                (-3200, 0, -1600, 800)
            ]),
            256
        );
    }

    // The frame's whole charge counts the rectangle pixels once, not once per rectangle per
    // frame pixel: sixty markers at 3840x2160 are charged their area.
    // REQ: OA-DSP-053
    #[test]
    fn many_markers_on_a_large_frame_are_charged_their_area() {
        let spec = FrameSpec {
            width: 3840,
            height: 2160,
            stride: 3840 * 4,
        };
        let mut l = list_new(big()).unwrap();
        let empty = render_work_charge(&l, &spec).unwrap();
        for i in 0..60 {
            push_rect(&mut l, (i * 256, 0), (i * 256 + 256, 256), 1, 0).unwrap();
        }
        let with = render_work_charge(&l, &spec).unwrap();
        // 60 rows of the table at (layers + 16) each, and 60 markers of 256 pixels.
        assert_eq!(with - empty, 60 * (MAX_LAYERS as u128 + 16) + 60 * 256);
        assert!(with < MAX_RENDER_WORK);
    }

    // REQ: OA-DSP-053
    #[test]
    fn frame_byte_bound_is_fixed_width_and_target_independent() {
        let just_below = FrameSpec {
            width: 1,
            height: 2,
            stride: (MAX_FRAME_BYTES as u32 / 8) * 4,
        };
        let below_len = frame_len_bytes(&just_below);
        assert_eq!(below_len, MAX_FRAME_BYTES - 7);
        assert!(check_frame(&just_below, below_len as usize).is_ok());

        let just_above = FrameSpec {
            width: 1,
            height: 2,
            stride: (MAX_FRAME_BYTES as u32 / 2) + 1,
        };
        let above_len = frame_len_bytes(&just_above);
        assert!(matches!(
            check_frame(&just_above, usize::MAX),
            Err(RenderError::WorkLimit { requested, limit })
                if requested == u128::from(above_len)
                    && limit == u128::from(MAX_FRAME_BYTES)
        ));
    }

    // Derivation: each refusal reads as its own sentence with the value it names.
    // REQ: OA-DSP-053
    #[test]
    fn every_render_error_reads_as_its_own_sentence() {
        assert_eq!(RenderError::BadFrame("x").to_string(), "bad frame: x");
        assert_eq!(
            RenderError::FaultedList.to_string(),
            "the display list overflowed; frame refused"
        );
        assert_eq!(
            RenderError::BadList("y").to_string(),
            "inconsistent display list: y"
        );
        assert_eq!(RenderError::Hash.to_string(), "frame hash failed");
        assert_eq!(
            RenderError::WorkLimit {
                requested: 9,
                limit: 4
            }
            .to_string(),
            "render work 9 exceeds limit 4; frame refused"
        );
    }

    fn one_of_each() -> DisplayList {
        let mut l = list_new(ListCaps {
            lines: 1,
            rects: 1,
            circles: 1,
            polylines: 1,
            poly_vertices: 2,
            texts: 1,
            text_bytes: 8,
        })
        .unwrap();
        push_line(&mut l, (0, 0), (16, 16), 1, 0).unwrap();
        push_rect(&mut l, (0, 0), (16, 16), 1, 0).unwrap();
        push_circle(&mut l, (0, 0), 16, 1, 0).unwrap();
        begin_polyline(&mut l, 1, 0).unwrap();
        push_vertex(&mut l, 0, 0).unwrap();
        push_text(&mut l, (0, 0), 10, 0, 1, 0, "A").unwrap();
        l
    }

    // Derivation: a frame wider or taller than 65,536 is refused by its own text, and a list whose
    // public columns were edited by hand is refused column by column: rectangles, circles,
    // polylines (their own columns and the two vertex arrays), texts, then a colour or layer out of
    // range in each of the five tables, a line or polyline width not 1 or 2, a text size of zero.
    // REQ: OA-DSP-053
    #[test]
    fn a_frame_past_65536_and_a_list_edited_by_hand_are_refused_with_their_own_text() {
        let spec = FrameSpec {
            width: 65_537,
            height: 1,
            stride: 65_537 * 4,
        };
        assert_eq!(
            check_frame(&spec, 1 << 30),
            Err(RenderError::BadFrame(
                "width and height must be at most 65536"
            ))
        );
        let tall = FrameSpec {
            width: 1,
            height: 65_537,
            stride: 4,
        };
        assert_eq!(
            check_frame(&tall, 1 << 30),
            Err(RenderError::BadFrame(
                "width and height must be at most 65536"
            ))
        );
        assert!(validate_list(&one_of_each()).is_ok());
        type Edit = fn(&mut DisplayList);
        let cases: [(Edit, &str); 17] = [
            (
                |l| {
                    let _ = l.rects.y0.pop();
                },
                "rect columns differ in length",
            ),
            (
                |l| {
                    let _ = l.circles.layer.pop();
                },
                "circle columns differ in length",
            ),
            (
                |l| {
                    let _ = l.poly_y.pop();
                },
                "polyline columns differ in length",
            ),
            (
                |l| {
                    let _ = l.polylines.width.pop();
                },
                "polyline columns differ in length",
            ),
            (
                |l| {
                    let _ = l.texts.layer.pop();
                },
                "text columns differ in length",
            ),
            (
                |l| l.rects.colour[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.circles.colour[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.polylines.colour[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.texts.colour[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.rects.layer[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.circles.layer[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.polylines.layer[0] = 200,
                "a colour or layer index is out of range",
            ),
            (
                |l| l.texts.layer[0] = 200,
                "a colour or layer index is out of range",
            ),
            (|l| l.lines.width[0] = 3, "a line width is not 1 or 2"),
            (|l| l.polylines.width[0] = 3, "a line width is not 1 or 2"),
            (|l| l.texts.size[0] = 0, "a text size is zero"),
            (
                |l| l.polylines.start[0] = 5,
                "a polyline runs past the vertex array",
            ),
        ];
        for (n, (edit, text)) in cases.iter().enumerate() {
            let mut l = one_of_each();
            edit(&mut l);
            assert_eq!(
                validate_list(&l),
                Err(RenderError::BadList(text)),
                "case {n}"
            );
        }
    }

    // Derivation: a table of more than 2^24 rows, or more text than 2^26 bytes, is refused before
    // any pixel is written; the same sizes are refused by the work charge, and so are more rows
    // than five full tables (5 * 2^24) or more vertices than one.
    // REQ: OA-DSP-053
    #[test]
    fn a_list_past_the_row_and_byte_limits_is_refused_before_any_pixel() {
        let spec = FrameSpec {
            width: 4,
            height: 4,
            stride: 16,
        };
        let work = |requested: u128| RenderError::WorkLimit {
            requested,
            limit: MAX_RENDER_WORK,
        };
        let mut long_poly = one_of_each();
        long_poly.poly_x = vec![0; MAX_LIST_ROWS + 1];
        assert_eq!(
            prepare(&long_poly, &spec, 64),
            Err(work(MAX_RENDER_WORK + 1))
        );
        assert_eq!(
            render_work_charge(&long_poly, &spec),
            Err(work(5 + (MAX_LIST_ROWS as u128 + 1) + 1))
        );
        let mut long_text = one_of_each();
        long_text.text = "A".repeat(MAX_LIST_TEXT_BYTES + 1);
        assert_eq!(
            prepare(&long_text, &spec, 64),
            Err(work(MAX_RENDER_WORK + 1))
        );
        assert_eq!(
            render_work_charge(&long_text, &spec),
            Err(work(5 + 1 + MAX_LIST_TEXT_BYTES as u128 + 1))
        );
        let mut many = one_of_each();
        many.lines.x0 = vec![0; MAX_LIST_ROWS * 5 + 1];
        assert_eq!(
            render_work_charge(&many, &spec),
            Err(work((MAX_LIST_ROWS as u128) * 5 + 1 + 4 + 1 + 1))
        );
        let mut tall = one_of_each();
        tall.lines.x0 = vec![0; MAX_LIST_ROWS + 1];
        assert_eq!(prepare(&tall, &spec, 64), Err(work(MAX_RENDER_WORK + 1)));
    }

    // Derivation: the first step of a search over a range that is empty, or whose last step does not
    // satisfy it, finds nothing; over a range that does, it finds the first that does.
    // REQ: OA-DSP-053
    #[test]
    fn the_first_true_step_is_found_only_in_a_range_that_has_one() {
        assert_eq!(first_true(5, 3, |_| true), None);
        assert_eq!(first_true(0, 10, |i| i > 20), None);
        assert_eq!(first_true(0, 10, |i| i >= 4), Some(4));
        assert_eq!(first_true(7, 7, |_| true), Some(7));
    }

    // Derivation: a line whose two ends are the same pixel is that one pixel, drawn once, and no
    // division by its zero length is made.
    // REQ: OA-DSP-053
    #[test]
    fn a_line_from_a_pixel_to_itself_is_that_pixel() {
        let mut buf = vec![0u8; 4 * 4 * 4];
        let mut c = Canvas {
            buf: &mut buf,
            w: 4,
            h: 4,
            stride: 16,
            lo: 0,
            hi: 4,
        };
        draw_line(&mut c, [1, 2, 3, 4], (16 * 2 + 3, 16), (16 * 2 + 5, 16 + 4));
        assert_eq!(&buf[(4 + 2) * 4..(4 + 2) * 4 + 4], [1, 2, 3, 4]);
        assert_eq!(
            buf.chunks_exact(4).filter(|p| *p == [1, 2, 3, 4]).count(),
            1
        );
    }
}
