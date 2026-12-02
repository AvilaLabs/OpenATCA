//! Controller tools (**core**, B1, B2): range and bearing lines, halo rings, minimum-separation
//! readouts, the track-history length and the quick looks at another sector's data blocks. A
//! pure function from the tool table and the displayed targets to display-list commands, appended
//! after the traffic. Nothing here reads a clock or a file (SCOPE design principle 9).
//!
//! These are controller aids. They draw on their own layer, change no alert and no safety text,
//! and an empty [`CtlTools`] appends nothing, so a frame without a tool is the frame without this
//! module. Every table is bounded ([`MAX_LINES`], [`MAX_HALOS`], [`MAX_SEPS`], [`MAX_QUICK`]); an
//! entry past a bound is refused with a reason ([`CtlTools`] never grows).
//!
//! Anchors name a target by its address, so a line, ring or readout follows the target from frame
//! to frame. A target that is not on the scope this frame is counted in [`CtlStats::lost`]; the
//! tool is kept and is drawn again when the target returns.
//!
//! # Bearing
//!
//! The repository holds no magnetic variation, so a bearing is TRUE and the readout says so with
//! a `T` after the three digits (`045T`). Distances are geodesic, in nautical miles to 0.1.
//!
//! # Minimum separation
//!
//! The closest approach of two targets that each hold their current ground speed and track:
//! relative motion in the local tangent plane at the first target (flat to well under 1% at
//! sector range). Time is the time to that point, never negative (diverging targets read `0:00`
//! and their current distance) and shown to `60:00+` at most. Targets without a ground speed or
//! track read `MIN NO VEL`. This is an aid. It never reads or changes an alert.

use crate::core::font::{text_block_bounds_px, TextBounds};
use crate::core::list::{
    push_circle, push_line, push_text, DisplayError, DisplayList, ListCaps, ALIGN_LEFT, ALIGN_RIGHT,
};
use crate::core::palette;
use crate::core::project::{project, Projection};
use crate::core::text::{
    text_new, text_push_char, text_push_dec, text_push_str, text_str, TextBuf,
};
use crate::core::traffic::{TargetColumns, NO_U16};
use oa_geo::{Ellipsoid, LatLon};

/// Layer of the tools: above the data blocks, below the interaction text.
pub const LAYER_CTL: u8 = 11;
/// Most range and bearing lines active at once.
pub const MAX_LINES: usize = 4;
/// Most halo rings active at once.
pub const MAX_HALOS: usize = 4;
/// Most minimum-separation readouts active at once.
pub const MAX_SEPS: usize = 4;
/// Most sectors under quick look at once.
pub const MAX_QUICK: usize = 2;
/// Longest history trail a controller can ask for, positions.
pub const MAX_TRAIL_N: u8 = 10;
/// Largest halo, tenths of a nautical mile (100 NM).
pub const MAX_HALO_TENTHS: u16 = 1000;
/// The longest time to closest approach shown, seconds.
pub const MAX_SEP_S: f64 = 3600.0;
const NM_M: f64 = 1852.0;
const KT_MS: f64 = 1852.0 / 3600.0;
const TEXT_SIZE: u8 = 10;
/// Text bytes of one readout (`123.4 NM 045T`, `MIN 123.4 NM 60:00+`), with room.
const READOUT_BYTES: usize = 32;

/// What a tool end is fixed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, a handful per session.
pub enum Anchor {
    /// A target, by aircraft address: the end follows it.
    Target(u32),
    /// A fixed point, 1e-7 degree.
    Point { lat_e7: i32, lon_e7: i32 },
}

/// One controller entry for the tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, one per entry.
pub enum CtlCommand {
    /// Range and bearing line between two anchors.
    Line(Anchor, Anchor),
    /// Halo of the given radius (tenths of a nautical mile) around a target.
    Halo(u32, u16),
    /// Minimum-separation readout between two targets.
    Sep(u32, u32),
    /// History trail length, 0 to [`MAX_TRAIL_N`] positions.
    Trail(u8),
    /// Quick look at the data blocks of a unit or sector (uppercase ASCII, zero padded).
    Look([u8; 8]),
    /// Remove every entry of one kind.
    Clear(CtlKind),
}

/// A kind of tool, for clearing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold enum.
pub enum CtlKind {
    Lines,
    Halos,
    Seps,
    Looks,
    All,
}

/// The tool tables. Bounded; entries are added through [`ctl_apply`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, one per session; every table is capped by the constants above.
pub struct CtlTools {
    lines: Vec<(Anchor, Anchor)>,
    halos: Vec<(u32, u16)>,
    seps: Vec<(u32, u32)>,
    quick: Vec<[u8; 8]>,
    trail_n: Option<u8>,
}

/// What one frame of tools drew, and what it could not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, one per frame.
pub struct CtlStats {
    pub lines: u32,
    pub halos: u32,
    pub seps: u32,
    /// Tools whose target is not on the scope this frame, or whose geometry did not project.
    pub lost: u32,
    /// Readouts that could not be placed clear of other text and are drawn on top of it.
    pub crowded: u32,
}

/// The list capacity the tools need; add it to the traffic caps when building a list.
pub const fn ctl_caps() -> ListCaps {
    ListCaps {
        lines: MAX_LINES + MAX_SEPS,
        rects: 0,
        circles: MAX_HALOS,
        polylines: 0,
        poly_vertices: 0,
        texts: MAX_READOUTS,
        text_bytes: MAX_READOUTS * READOUT_BYTES,
    }
}

/// No tool is active (no entry, no trail override, no quick look): the frame is unchanged.
pub fn ctl_is_empty(t: &CtlTools) -> bool {
    t.lines.is_empty() && t.halos.is_empty() && t.seps.is_empty() && t.quick.is_empty()
}

/// The history length the controller set, if any.
pub fn ctl_trail_n(t: &CtlTools) -> Option<u8> {
    t.trail_n
}

/// The sectors under quick look.
pub fn ctl_quick(t: &CtlTools) -> &[[u8; 8]] {
    &t.quick
}

/// Counts of active entries: lines, halos, separations, quick looks.
pub fn ctl_counts(t: &CtlTools) -> (usize, usize, usize, usize) {
    (t.lines.len(), t.halos.len(), t.seps.len(), t.quick.len())
}

/// Applies one entry. A refusal names its reason and changes nothing. A repeat of an entry that is
/// already active is accepted and changes nothing.
pub fn ctl_apply(t: &mut CtlTools, cmd: CtlCommand) -> Result<(), &'static str> {
    match cmd {
        CtlCommand::Line(a, b) => {
            if a == b {
                return Err("RBL needs two different ends");
            }
            if let (Anchor::Point { .. }, Anchor::Point { .. }) = (a, b) {
                return Err("RBL needs at least one target");
            }
            if t.lines.contains(&(a, b)) {
                return Ok(());
            }
            if t.lines.len() >= MAX_LINES {
                return Err("RBL table full (4 lines): CLEAR RBL first");
            }
            t.lines.push((a, b));
        }
        CtlCommand::Halo(addr, tenths) => {
            if tenths == 0 || tenths > MAX_HALO_TENTHS {
                return Err("HALO radius must be 0.1 to 100 NM");
            }
            if let Some(h) = t.halos.iter_mut().find(|h| h.0 == addr) {
                h.1 = tenths; // one halo per target: a new radius replaces the old
                return Ok(());
            }
            if t.halos.len() >= MAX_HALOS {
                return Err("HALO table full (4 rings): CLEAR HALO first");
            }
            t.halos.push((addr, tenths));
        }
        CtlCommand::Sep(a, b) => {
            if a == b {
                return Err("SEP needs two different targets");
            }
            if t.seps
                .iter()
                .any(|&(x, y)| (x, y) == (a, b) || (x, y) == (b, a))
            {
                return Ok(());
            }
            if t.seps.len() >= MAX_SEPS {
                return Err("SEP table full (4 readouts): CLEAR SEP first");
            }
            t.seps.push((a, b));
        }
        CtlCommand::Trail(n) => {
            if n > MAX_TRAIL_N {
                return Err("TRAIL must be 0 to 10");
            }
            t.trail_n = Some(n);
        }
        CtlCommand::Look(name) => {
            if name[0] == 0 {
                return Err("LOOK needs a sector or position name");
            }
            if t.quick.contains(&name) {
                return Ok(());
            }
            if t.quick.len() >= MAX_QUICK {
                return Err("LOOK table full (2 sectors): CLEAR LOOK first");
            }
            t.quick.push(name);
        }
        CtlCommand::Clear(kind) => {
            if matches!(kind, CtlKind::Lines | CtlKind::All) {
                t.lines.clear();
            }
            if matches!(kind, CtlKind::Halos | CtlKind::All) {
                t.halos.clear();
            }
            if matches!(kind, CtlKind::Seps | CtlKind::All) {
                t.seps.clear();
            }
            if matches!(kind, CtlKind::Looks | CtlKind::All) {
                t.quick.clear();
            }
        }
    }
    Ok(())
}

/// True when the owner (unit code, then sector code, four bytes each, padded with zero or space)
/// is the named unit, the named sector or the two together. The name is uppercase ASCII, zero
/// padded.
pub fn owner_matches(owner: [u8; 8], name: [u8; 8]) -> bool {
    fn trim(b: &[u8]) -> &[u8] {
        let end = b
            .iter()
            .rposition(|&c| c != 0 && c != b' ')
            .map_or(0, |i| i + 1);
        b.get(..end).unwrap_or(&[])
    }
    let name = trim(&name);
    if name.is_empty() {
        return false;
    }
    let unit = owner.get(..4).map_or(&[][..], trim);
    let sector = owner.get(4..).map_or(&[][..], trim);
    let mut joined = [0u8; 8];
    let (ul, sl) = (unit.len(), sector.len());
    if let Some(d) = joined.get_mut(..ul) {
        d.copy_from_slice(unit);
    }
    if let Some(d) = joined.get_mut(ul..ul + sl) {
        d.copy_from_slice(sector);
    }
    let whole = joined.get(..ul + sl).unwrap_or(&[]);
    name == unit || name == sector || name == whole
}

/// Geodesic distance (metres) and true bearing (degrees, 0 to 360) from `a` to `b`, 1e-7 degree.
pub fn range_bearing(ell: &Ellipsoid, a: (i32, i32), b: (i32, i32)) -> Option<(f64, f64)> {
    let inv = ell.inverse(latlon(a)?, latlon(b)?).ok()?;
    let mut az = inv.azimuth1_deg;
    if az < 0.0 {
        az += 360.0;
    }
    Some((inv.distance_m, az))
}

/// The closest approach of two targets, each holding its ground speed (tenths of knots) and track
/// (tenths of degrees): metres, and seconds from now (clamped to [`MAX_SEP_S`], with the flag
/// saying it was). `None` when a velocity or position is missing.
pub fn min_separation(
    ell: &Ellipsoid,
    a: (i32, i32, u16, u16),
    b: (i32, i32, u16, u16),
) -> Option<(f64, f64, bool)> {
    if a.2 == NO_U16 || a.3 == NO_U16 || b.2 == NO_U16 || b.3 == NO_U16 {
        return None;
    }
    let (d, az) = range_bearing(ell, (a.0, a.1), (b.0, b.1))?;
    let az = az.to_radians();
    let (rx, ry) = (d * oa_math::sin(az), d * oa_math::cos(az));
    let vel = |gs: u16, trk: u16| {
        let v = f64::from(gs) * 0.1 * KT_MS;
        let t = (f64::from(trk) * 0.1).to_radians();
        (v * oa_math::sin(t), v * oa_math::cos(t))
    };
    let (va, vb) = (vel(a.2, a.3), vel(b.2, b.3));
    let (vx, vy) = (vb.0 - va.0, vb.1 - va.1);
    let vv = vx * vx + vy * vy;
    let mut t = if vv > 1e-9 {
        -(rx * vx + ry * vy) / vv
    } else {
        0.0
    };
    if t < 0.0 {
        t = 0.0;
    }
    let clamped = t > MAX_SEP_S;
    if clamped {
        t = MAX_SEP_S;
    }
    let (cx, cy) = (rx + vx * t, ry + vy * t);
    Some((oa_math::hypot(cx, cy), t, clamped))
}

fn latlon(p: (i32, i32)) -> Option<LatLon> {
    LatLon::new(f64::from(p.0) * 1e-7, f64::from(p.1) * 1e-7).ok()
}

fn to_e7(deg: f64) -> Option<i32> {
    let v = oa_ieee::round(deg * 1e7);
    (v.is_finite() && v.abs() <= 1.8e9).then_some(v as i32)
}

fn push_tenths(b: &mut TextBuf, tenths: u64) {
    text_push_dec(b, tenths / 10, 1);
    text_push_char(b, b'.');
    text_push_dec(b, tenths % 10, 1);
}

/// `12.3 NM 045T`.
fn rbl_text(metres: f64, bearing: f64) -> TextBuf {
    let mut b = text_new();
    push_tenths(&mut b, oa_ieee::round(metres / NM_M * 10.0) as u64);
    text_push_str(&mut b, " NM ");
    let deg = (oa_ieee::round(bearing) as u64) % 360;
    text_push_dec(&mut b, if deg == 0 { 360 } else { deg }, 3);
    text_push_char(&mut b, b'T');
    b
}

/// `MIN 2.4 NM 1:35`, or `MIN NO VEL`.
fn sep_text(sep: Option<(f64, f64, bool)>) -> TextBuf {
    let mut b = text_new();
    text_push_str(&mut b, "MIN ");
    let Some((metres, secs, clamped)) = sep else {
        text_push_str(&mut b, "NO VEL");
        return b;
    };
    push_tenths(&mut b, oa_ieee::round(metres / NM_M * 10.0) as u64);
    text_push_str(&mut b, " NM ");
    let s = oa_ieee::round(secs) as u64;
    text_push_dec(&mut b, s / 60, 1);
    text_push_char(&mut b, b':');
    text_push_dec(&mut b, s % 60, 2);
    if clamped {
        text_push_char(&mut b, b'+');
    }
    b
}

struct Frame<'a> {
    proj: &'a Projection,
    ell: &'a Ellipsoid,
    cols: &'a TargetColumns<'a>,
}

impl Frame<'_> {
    /// Position (1e-7 degree) of an anchor on this frame.
    fn pos(&self, a: Anchor) -> Option<(i32, i32)> {
        match a {
            Anchor::Point { lat_e7, lon_e7 } => Some((lat_e7, lon_e7)),
            Anchor::Target(addr) => {
                let i = self.cols.addr.iter().position(|&x| x == addr)?;
                Some((*self.cols.lat_e7.get(i)?, *self.cols.lon_e7.get(i)?))
            }
        }
    }

    fn kin(&self, addr: u32) -> Option<(i32, i32, u16, u16)> {
        let i = self.cols.addr.iter().position(|&x| x == addr)?;
        Some((
            *self.cols.lat_e7.get(i)?,
            *self.cols.lon_e7.get(i)?,
            *self.cols.gs_dkt.get(i)?,
            *self.cols.track_ddeg.get(i)?,
        ))
    }

    fn screen(&self, p: (i32, i32)) -> Option<(i32, i32)> {
        project(self.proj, p.0, p.1)
    }
}

/// The readouts of one frame, kept until every line is drawn so each can be placed clear of the
/// others and of the text already on the list.
struct Readouts {
    n: usize,
    mid: [(i32, i32); MAX_READOUTS],
    text: [TextBuf; MAX_READOUTS],
}

/// One readout per line and per separation.
const MAX_READOUTS: usize = MAX_LINES + MAX_SEPS;
/// Rows tried on each side of the midpoint, nearest first: 0, -1, +1, -2, +2, ...
const ROW_STEPS: i32 = 9;
/// More than the 16 px a readout's box is high, so neighbouring rows never meet.
const ROW_PITCH_PX: i32 = 18;
const SIDE_GAP_PX: i32 = 6;

/// A line, from the screen positions of both ends; its readout waits in `out`.
fn draw_line_text(
    l: &mut DisplayList,
    out: &mut Readouts,
    s0: (i32, i32),
    s1: (i32, i32),
    text: TextBuf,
) -> Result<(), DisplayError> {
    push_line(l, s0, s1, palette::TARGET, LAYER_CTL)?;
    let mid = (
        (s0.0 / 2).saturating_add(s1.0 / 2),
        (s0.1 / 2).saturating_add(s1.1 / 2),
    );
    if let (Some(m), Some(t)) = (out.mid.get_mut(out.n), out.text.get_mut(out.n)) {
        *m = mid;
        *t = text;
        out.n += 1;
    }
    Ok(())
}

fn row_offset(k: i32) -> i32 {
    // 0, -1, +1, -2, +2, ...
    let r = (k + 1) / 2;
    if k % 2 == 1 {
        -r
    } else {
        r
    }
}

fn bounds_of(anchor: (i32, i32), align: u8, chars: usize) -> TextBounds {
    text_block_bounds_px(anchor, TEXT_SIZE, align, chars, 1, u32::from(TEXT_SIZE))
}

/// Pixel box of text row `i` of the list.
pub fn ctl_text_bounds(l: &DisplayList, i: usize) -> Option<TextBounds> {
    let (x, y) = (l.texts.x.get(i)?, l.texts.y.get(i)?);
    let (size, align) = (*l.texts.size.get(i)?, *l.texts.align.get(i)?);
    let chars = usize::try_from(*l.texts.len.get(i)?).ok()?;
    Some(text_block_bounds_px(
        (*x, *y),
        size,
        align,
        chars,
        1,
        u32::from(size),
    ))
}

fn boxes_meet(a: &TextBounds, b: &TextBounds) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// Places every readout beside its line's midpoint at the nearest of ROW_STEPS rows on each side
/// that meets no readout already placed and none of the first `existing` text rows of the list
/// (the data blocks and labels). One that cannot be placed clear is drawn at the midpoint anyway,
/// and counted.
fn place_readouts(
    l: &mut DisplayList,
    out: &Readouts,
    existing: usize,
) -> Result<u32, DisplayError> {
    let mut placed = [TextBounds {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    }; MAX_READOUTS];
    let mut crowded = 0u32;
    for i in 0..out.n {
        let (Some(&mid), Some(text)) = (out.mid.get(i), out.text.get(i)) else {
            continue;
        };
        let s = text_str(text);
        let mut chosen: Option<((i32, i32), u8, TextBounds)> = None;
        'search: for side in [ALIGN_LEFT, ALIGN_RIGHT] {
            for k in 0..ROW_STEPS {
                let dx = if side == ALIGN_LEFT {
                    SIDE_GAP_PX
                } else {
                    -SIDE_GAP_PX
                };
                let at = (
                    mid.0.saturating_add(dx * 16),
                    mid.1
                        .saturating_add((row_offset(k) * ROW_PITCH_PX - 5) * 16),
                );
                let bb = bounds_of(at, side, s.len());
                let clear = placed.iter().take(i).all(|p| !boxes_meet(&bb, p))
                    && (0..existing)
                        .all(|r| ctl_text_bounds(l, r).is_none_or(|o| !boxes_meet(&bb, &o)));
                if clear {
                    chosen = Some((at, side, bb));
                    break 'search;
                }
            }
        }
        let (at, side, bb) = chosen.unwrap_or_else(|| {
            crowded += 1;
            let at = (
                mid.0.saturating_add(SIDE_GAP_PX * 16),
                mid.1.saturating_sub(5 * 16),
            );
            (at, ALIGN_LEFT, bounds_of(at, ALIGN_LEFT, s.len()))
        });
        if let Some(p) = placed.get_mut(i) {
            *p = bb;
        }
        push_text(l, at, TEXT_SIZE, side, palette::TEXT, LAYER_CTL, s)?;
    }
    Ok(crowded)
}

fn draw_rbl(
    f: &Frame<'_>,
    l: &mut DisplayList,
    out: &mut Readouts,
    a: Anchor,
    b: Anchor,
) -> Result<bool, DisplayError> {
    let (Some(pa), Some(pb)) = (f.pos(a), f.pos(b)) else {
        return Ok(false);
    };
    let (Some(sa), Some(sb), Some((m, az))) =
        (f.screen(pa), f.screen(pb), range_bearing(f.ell, pa, pb))
    else {
        return Ok(false);
    };
    draw_line_text(l, out, sa, sb, rbl_text(m, az))?;
    Ok(true)
}

/// Screen radius (1/16 pixel) of the circle of true radius `metres` about `at`.
fn halo_radius16(f: &Frame<'_>, here: (i32, i32), pos: (i32, i32), metres: f64) -> Option<i32> {
    let east = f.ell.direct(latlon(pos)?, 90.0, metres).ok()?.position;
    let p = f.screen((to_e7(east.lat())?, to_e7(east.lon())?))?;
    let d = oa_math::hypot(f64::from(p.0 - here.0), f64::from(p.1 - here.1));
    let r = oa_ieee::round(d);
    (d.is_finite() && r <= f64::from(1 << 28)).then_some(r as i32)
}

fn draw_halo(
    f: &Frame<'_>,
    l: &mut DisplayList,
    addr: u32,
    tenths: u16,
) -> Result<bool, DisplayError> {
    let Some(pos) = f.pos(Anchor::Target(addr)) else {
        return Ok(false);
    };
    let Some(here) = f.screen(pos) else {
        return Ok(false);
    };
    let Some(r) = halo_radius16(f, here, pos, f64::from(tenths) * 0.1 * NM_M) else {
        return Ok(false);
    };
    push_circle(l, here, r, palette::TARGET, LAYER_CTL)?;
    Ok(true)
}

fn draw_sep(
    f: &Frame<'_>,
    l: &mut DisplayList,
    out: &mut Readouts,
    a: u32,
    b: u32,
) -> Result<bool, DisplayError> {
    let (Some(ka), Some(kb)) = (f.kin(a), f.kin(b)) else {
        return Ok(false);
    };
    let (Some(sa), Some(sb)) = (f.screen((ka.0, ka.1)), f.screen((kb.0, kb.1))) else {
        return Ok(false);
    };
    draw_line_text(l, out, sa, sb, sep_text(min_separation(f.ell, ka, kb)))?;
    Ok(true)
}

/// Appends every active tool, on the WGS-84 ellipsoid. Appends nothing when none is active.
pub fn append_ctl_tools(
    l: &mut DisplayList,
    proj: &Projection,
    cols: &TargetColumns<'_>,
    t: &CtlTools,
) -> Result<CtlStats, DisplayError> {
    let mut st = CtlStats::default();
    let existing = l.texts.x.len();
    let mut out = Readouts {
        n: 0,
        mid: [(0, 0); MAX_READOUTS],
        text: core::array::from_fn(|_| text_new()),
    };
    let ell = oa_geo::wgs84();
    let f = Frame {
        proj,
        ell: &ell,
        cols,
    };
    for &(a, b) in &t.lines {
        if draw_rbl(&f, l, &mut out, a, b)? {
            st.lines += 1;
        } else {
            st.lost += 1;
        }
    }
    for &(addr, tenths) in &t.halos {
        if draw_halo(&f, l, addr, tenths)? {
            st.halos += 1;
        } else {
            st.lost += 1;
        }
    }
    for &(a, b) in &t.seps {
        if draw_sep(&f, l, &mut out, a, b)? {
            st.seps += 1;
        } else {
            st.lost += 1;
        }
    }
    st.crowded = place_readouts(l, &out, existing)?;
    Ok(st)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oa_geo::wgs84;

    const A: (i32, i32) = (419_786_000, -879_048_000);

    // A point 1 NM due north of A, to 1e-7 degree.
    fn north(nm: f64) -> (i32, i32) {
        let p = wgs84()
            .direct(latlon(A).unwrap(), 0.0, nm * NM_M)
            .unwrap()
            .position;
        (to_e7(p.lat()).unwrap(), to_e7(p.lon()).unwrap())
    }

    // REQ: OA-DSP-114
    #[test]
    fn range_and_bearing_read_to_a_tenth_and_whole_degrees_true() {
        let ell = wgs84();
        let (m, az) = range_bearing(&ell, A, north(10.0)).unwrap();
        assert!((m / NM_M - 10.0).abs() < 0.001);
        assert_eq!(text_str(&rbl_text(m, az)), "10.0 NM 360T");
        let east = ell
            .direct(latlon(A).unwrap(), 90.0, 12.34 * NM_M)
            .unwrap()
            .position;
        let (m, az) = range_bearing(
            &ell,
            A,
            (to_e7(east.lat()).unwrap(), to_e7(east.lon()).unwrap()),
        )
        .unwrap();
        assert_eq!(text_str(&rbl_text(m, az)), "12.3 NM 090T");
    }

    // REQ: OA-DSP-114
    #[test]
    fn minimum_separation_is_distance_and_time_to_closest_approach() {
        let ell = wgs84();
        // A flies north at 300 kt. B starts 10 NM east and 2 NM north of A and flies south at
        // 300 kt: the relative speed is 600 kt (10 NM/min), so they are abeam, 10 NM apart, in
        // 12 s.
        let b_start = ell
            .direct(latlon(north(2.0)).unwrap(), 90.0, 10.0 * NM_M)
            .unwrap()
            .position;
        let b = (to_e7(b_start.lat()).unwrap(), to_e7(b_start.lon()).unwrap());
        let (d, t, clamped) =
            min_separation(&ell, (A.0, A.1, 3000, 0), (b.0, b.1, 3000, 1800)).unwrap();
        assert!(!clamped);
        assert!((d / NM_M - 10.0).abs() < 0.05, "{}", d / NM_M);
        assert!((t - 12.0).abs() < 0.5, "{t}");
        assert_eq!(text_str(&sep_text(Some((d, t, false)))), "MIN 10.0 NM 0:12");
    }

    // REQ: OA-DSP-114
    #[test]
    fn minimum_separation_diverging_reads_now_and_missing_velocity_is_said() {
        let ell = wgs84();
        let b = north(5.0);
        // B is north of A and flies north faster: moving apart, closest approach is now.
        let (d, t, _) = min_separation(&ell, (A.0, A.1, 2000, 0), (b.0, b.1, 4000, 0)).unwrap();
        assert!((d / NM_M - 5.0).abs() < 0.01);
        assert_eq!(t, 0.0);
        assert!(min_separation(&ell, (A.0, A.1, NO_U16, 0), (b.0, b.1, 4000, 0)).is_none());
        assert_eq!(text_str(&sep_text(None)), "MIN NO VEL");
        // Same course and speed: never closer than now, and the time is not a division by zero.
        let (_, t, _) = min_separation(&ell, (A.0, A.1, 2000, 0), (b.0, b.1, 2000, 0)).unwrap();
        assert_eq!(t, 0.0);
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_long_time_to_closest_approach_is_capped_and_marked() {
        let ell = wgs84();
        let b = north(100.0);
        // 100 NM apart, closing at 20 kt: 5 h to meet.
        let (_, t, clamped) =
            min_separation(&ell, (A.0, A.1, 1100, 0), (b.0, b.1, 900, 0)).unwrap();
        assert!(clamped);
        assert_eq!(t, MAX_SEP_S);
        assert!(text_str(&sep_text(min_separation(
            &ell,
            (A.0, A.1, 1100, 0),
            (b.0, b.1, 900, 0)
        )))
        .ends_with("60:00+"));
    }

    // REQ: OA-DSP-117
    #[test]
    fn tables_are_bounded_and_refusals_say_why() {
        let mut t = CtlTools::default();
        assert!(ctl_is_empty(&t));
        for i in 0..MAX_LINES as u32 {
            ctl_apply(
                &mut t,
                CtlCommand::Line(Anchor::Target(1 + i), Anchor::Target(100)),
            )
            .unwrap();
        }
        let r = ctl_apply(
            &mut t,
            CtlCommand::Line(Anchor::Target(50), Anchor::Target(100)),
        );
        assert_eq!(r, Err("RBL table full (4 lines): CLEAR RBL first"));
        // A repeat of an active entry is accepted and adds nothing.
        ctl_apply(
            &mut t,
            CtlCommand::Line(Anchor::Target(1), Anchor::Target(100)),
        )
        .unwrap();
        assert_eq!(ctl_counts(&t).0, MAX_LINES);
        assert!(ctl_apply(
            &mut t,
            CtlCommand::Line(Anchor::Target(7), Anchor::Target(7))
        )
        .is_err());
        let p = Anchor::Point {
            lat_e7: 1,
            lon_e7: 1,
        };
        assert!(ctl_apply(&mut t, CtlCommand::Line(p, p)).is_err());
        for i in 0..MAX_HALOS as u32 {
            ctl_apply(&mut t, CtlCommand::Halo(i + 1, 30)).unwrap();
        }
        assert!(ctl_apply(&mut t, CtlCommand::Halo(99, 30)).is_err());
        // A new radius for a target with a ring replaces it, even at the bound.
        ctl_apply(&mut t, CtlCommand::Halo(1, 50)).unwrap();
        assert_eq!(t.halos.first(), Some(&(1, 50)));
        assert!(ctl_apply(&mut t, CtlCommand::Halo(1, 0)).is_err());
        assert!(ctl_apply(&mut t, CtlCommand::Halo(1, MAX_HALO_TENTHS + 1)).is_err());
        for i in 0..MAX_SEPS as u32 {
            ctl_apply(&mut t, CtlCommand::Sep(i + 1, 200)).unwrap();
        }
        assert!(ctl_apply(&mut t, CtlCommand::Sep(77, 200)).is_err());
        // The pair is unordered.
        ctl_apply(&mut t, CtlCommand::Sep(200, 1)).unwrap();
        assert_eq!(ctl_counts(&t).2, MAX_SEPS);
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU12\0\0\0")).unwrap();
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU13\0\0\0")).unwrap();
        assert!(ctl_apply(&mut t, CtlCommand::Look(*b"ZAU14\0\0\0")).is_err());
        assert!(ctl_apply(&mut t, CtlCommand::Trail(11)).is_err());
        ctl_apply(&mut t, CtlCommand::Trail(10)).unwrap();
        assert_eq!(ctl_trail_n(&t), Some(10));
        ctl_apply(&mut t, CtlCommand::Clear(CtlKind::All)).unwrap();
        assert!(ctl_is_empty(&t));
        assert_eq!(ctl_trail_n(&t), Some(10));
    }

    // REQ: OA-DSP-116
    #[test]
    fn owner_names_match_unit_sector_or_both() {
        let owner = *b"ZAU\0\x31\x32\0\0";
        assert!(owner_matches(owner, *b"ZAU\0\0\0\0\0"));
        assert!(owner_matches(owner, *b"12\0\0\0\0\0\0"));
        assert!(owner_matches(owner, *b"ZAU12\0\0\0"));
        assert!(!owner_matches(owner, *b"ZAU13\0\0\0"));
        assert!(!owner_matches(owner, [0; 8]));
        assert!(!owner_matches([0; 8], *b"ZAU\0\0\0\0\0"));
    }
}
