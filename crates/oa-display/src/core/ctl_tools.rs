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

/// True when an entry names a target that is not in the displayed columns, so the tool is kept
/// but nothing is drawn for it. A line or readout is off the scope if either target is; a point
/// is never off the scope. One scan of the address column per named target.
pub fn ctl_target_off_scope(cmd: CtlCommand, cols: &TargetColumns<'_>) -> bool {
    let missing = |addr: u32| !cols.addr.contains(&addr);
    let anchor = |a: Anchor| matches!(a, Anchor::Target(addr) if missing(addr));
    match cmd {
        CtlCommand::Line(a, b) => anchor(a) || anchor(b),
        CtlCommand::Halo(addr, _) => missing(addr),
        CtlCommand::Sep(a, b) => missing(a) || missing(b),
        CtlCommand::Trail(_) | CtlCommand::Look(_) | CtlCommand::Clear(_) => false,
    }
}

/// Entry `at` of the tables in the order they are held, as [`ctl_apply`] takes it: applying
/// every entry to empty tables makes these tables again (a session's state).
pub fn ctl_entry(t: &CtlTools, mut at: usize) -> Option<CtlCommand> {
    let CtlTools {
        lines,
        halos,
        seps,
        quick,
        trail_n,
    } = t;
    if let Some(&(a, b)) = lines.get(at) {
        return Some(CtlCommand::Line(a, b));
    }
    at -= lines.len();
    if let Some(&(address, tenths)) = halos.get(at) {
        return Some(CtlCommand::Halo(address, tenths));
    }
    at -= halos.len();
    if let Some(&(a, b)) = seps.get(at) {
        return Some(CtlCommand::Sep(a, b));
    }
    at -= seps.len();
    if let Some(&unit) = quick.get(at) {
        return Some(CtlCommand::Look(unit));
    }
    at -= quick.len();
    trail_n.filter(|_| at == 0).map(CtlCommand::Trail)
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
    let (t, clamped) = approach_time(rx, ry, vx, vy);
    let (cx, cy) = (rx + vx * t, ry + vy * t);
    Some((oa_math::hypot(cx, cy), t, clamped))
}

/// Seconds from now to the closest approach of a relative position (`rx`, `ry`, metres) moving at
/// the relative velocity (`vx`, `vy`, m/s), never negative and at most [`MAX_SEP_S`]; the flag says
/// the cap applied. No relative motion (speed squared at or under 1e-9) reads 0.
fn approach_time(rx: f64, ry: f64, vx: f64, vy: f64) -> (f64, bool) {
    let vv = vx * vx + vy * vy;
    let t = if vv > 1e-9 {
        -(rx * vx + ry * vy) / vv
    } else {
        0.0
    };
    (oa_math::clamp_f64(t, 0.0, MAX_SEP_S), t > MAX_SEP_S)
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
    for (i, (mid, text)) in out.mid.iter().zip(&out.text).take(out.n).enumerate() {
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

/// Appends one halo of `tenths` of a nautical mile about target `addr`, as the tool would draw
/// it, without entering it in the tool tables. False when the target is not on the scope or the
/// ring does not project; nothing is appended then.
pub fn append_halo(
    l: &mut DisplayList,
    proj: &Projection,
    cols: &TargetColumns<'_>,
    addr: u32,
    tenths: u16,
) -> Result<bool, DisplayError> {
    let ell = oa_geo::wgs84();
    let f = Frame {
        proj,
        ell: &ell,
        cols,
    };
    draw_halo(&f, l, addr, tenths)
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
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use crate::core::list::list_new;
    use crate::core::project::projection_new;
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

    // REQ: OA-REG-155
    #[test]
    fn the_entries_of_the_tables_make_them_again() {
        let mut tools = CtlTools::default();
        let entries = [
            CtlCommand::Line(Anchor::Target(1), Anchor::Target(2)),
            CtlCommand::Halo(3, 50),
            CtlCommand::Sep(4, 5),
            CtlCommand::Look(*b"ZAU12\0\0\0"),
            CtlCommand::Trail(7),
        ];
        for entry in entries {
            ctl_apply(&mut tools, entry).expect("an entry");
        }
        let mut again = CtlTools::default();
        for (at, entry) in entries.iter().enumerate() {
            assert_eq!(ctl_entry(&tools, at), Some(*entry));
            ctl_apply(&mut again, *entry).expect("an entry");
        }
        assert_eq!(ctl_entry(&tools, entries.len()), None);
        assert_eq!(again, tools);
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

    // REQ: OA-DSP-117
    #[test]
    fn the_list_room_is_the_four_lines_four_separations_and_eight_readouts() {
        let c = ctl_caps();
        assert_eq!(c.lines, 8);
        assert_eq!(c.rects, 0);
        assert_eq!(c.circles, 4);
        assert_eq!(c.polylines, 0);
        assert_eq!(c.poly_vertices, 0);
        assert_eq!(c.texts, 8);
        // Eight readouts of 32 bytes.
        assert_eq!(c.text_bytes, 256);
    }

    // REQ: OA-DSP-117
    #[test]
    fn a_tool_of_any_one_kind_alone_makes_the_table_not_empty() {
        let mut t = CtlTools::default();
        assert!(ctl_is_empty(&t));
        ctl_apply(&mut t, CtlCommand::Halo(1, 5)).unwrap();
        assert!(!ctl_is_empty(&t));
        let mut t = CtlTools::default();
        ctl_apply(&mut t, CtlCommand::Sep(1, 2)).unwrap();
        assert!(!ctl_is_empty(&t));
        let mut t = CtlTools::default();
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU12\0\0\0")).unwrap();
        assert!(!ctl_is_empty(&t));
        let mut t = CtlTools::default();
        ctl_apply(
            &mut t,
            CtlCommand::Line(Anchor::Target(1), Anchor::Target(2)),
        )
        .unwrap();
        assert!(!ctl_is_empty(&t));
    }

    // REQ: OA-DSP-116
    #[test]
    fn the_quick_looks_are_the_sectors_asked_for_in_order() {
        let mut t = CtlTools::default();
        assert!(ctl_quick(&t).is_empty());
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU12\0\0\0")).unwrap();
        assert_eq!(ctl_quick(&t), &[*b"ZAU12\0\0\0"]);
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU13\0\0\0")).unwrap();
        assert_eq!(ctl_quick(&t), &[*b"ZAU12\0\0\0", *b"ZAU13\0\0\0"]);
        // A sector named with a first byte of zero is refused.
        assert!(ctl_apply(&mut t, CtlCommand::Look([0, b'A', 0, 0, 0, 0, 0, 0])).is_err());
    }

    // REQ: OA-DSP-117
    #[test]
    fn a_halo_of_exactly_the_largest_radius_and_of_one_tenth_is_accepted() {
        let mut t = CtlTools::default();
        ctl_apply(&mut t, CtlCommand::Halo(1, MAX_HALO_TENTHS)).unwrap();
        assert_eq!(t.halos, vec![(1, 1000)]);
        ctl_apply(&mut t, CtlCommand::Halo(2, 1)).unwrap();
        assert_eq!(t.halos, vec![(1, 1000), (2, 1)]);
        assert_eq!(
            ctl_apply(&mut t, CtlCommand::Halo(3, 1001)),
            Err("HALO radius must be 0.1 to 100 NM")
        );
        assert_eq!(
            ctl_apply(&mut t, CtlCommand::Halo(3, 0)),
            Err("HALO radius must be 0.1 to 100 NM")
        );
    }

    // REQ: OA-DSP-114
    #[test]
    fn bearings_are_0_to_360_with_west_at_270_and_north_at_zero() {
        let ell = wgs84();
        // Due north along one meridian: the azimuth is exactly zero, not 360.
        let (m, az) = range_bearing(&ell, A, (A.0 + 1_000_000, A.1)).unwrap();
        assert_eq!(az, 0.0);
        // 0.1 degree of latitude is 11.1 km.
        assert!((m - 11_100.0).abs() < 100.0, "{m}");
        // Due south along the meridian is 180.
        let (_, az) = range_bearing(&ell, A, (A.0 - 1_000_000, A.1)).unwrap();
        assert!((az - 180.0).abs() < 1e-9, "{az}");
        // 10 NM west: the initial azimuth is 270 less half the convergence of the meridians
        // (10 NM at 42 N spans 0.224 degrees of longitude; half of 0.224 sin 42 is 0.075).
        let w = ell
            .direct(latlon(A).unwrap(), 270.0, 10.0 * NM_M)
            .unwrap()
            .position;
        let (_, az) =
            range_bearing(&ell, A, (to_e7(w.lat()).unwrap(), to_e7(w.lon()).unwrap())).unwrap();
        assert!((az - 270.0).abs() < 0.2, "{az}");
        assert!(az > 0.0 && az < 360.0);
        // South-west is in the third quadrant.
        let (_, az) = range_bearing(&ell, A, (A.0 - 500_000, A.1 - 500_000)).unwrap();
        assert!(az > 180.0 && az < 270.0, "{az}");
        assert_eq!(text_str(&rbl_text(m, 270.4)), "6.0 NM 270T");
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_velocity_missing_from_either_target_in_either_field_is_no_separation() {
        let ell = wgs84();
        let b = north(5.0);
        let ok_a = (A.0, A.1, 2000, 0);
        let ok_b = (b.0, b.1, 4000, 0);
        assert!(min_separation(&ell, ok_a, ok_b).is_some());
        assert!(min_separation(&ell, (A.0, A.1, NO_U16, 0), ok_b).is_none());
        assert!(min_separation(&ell, (A.0, A.1, 2000, NO_U16), ok_b).is_none());
        assert!(min_separation(&ell, ok_a, (b.0, b.1, NO_U16, 0)).is_none());
        assert!(min_separation(&ell, ok_a, (b.0, b.1, 4000, NO_U16)).is_none());
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_head_on_pass_with_an_offset_reads_the_offset_at_the_time_of_abeam() {
        let ell = wgs84();
        // A flies east at 300 kt, B starts 10 NM east and 3 NM north of A and flies west at 300 kt.
        // They close at 600 kt (10 NM per minute) along the east axis: abeam in 60 s, 3 NM apart.
        let b_start = ell
            .direct(latlon(north(3.0)).unwrap(), 90.0, 10.0 * NM_M)
            .unwrap()
            .position;
        let b = (to_e7(b_start.lat()).unwrap(), to_e7(b_start.lon()).unwrap());
        let (d, t, clamped) =
            min_separation(&ell, (A.0, A.1, 3000, 900), (b.0, b.1, 3000, 2700)).unwrap();
        assert!(!clamped);
        assert!((t - 60.0).abs() < 0.5, "{t}");
        // The parallel B sits on bends 0.015 NM south over 10 NM.
        assert!((d / NM_M - 3.0).abs() < 0.05, "{}", d / NM_M);
        assert_eq!(text_str(&sep_text(Some((d, t, false)))), "MIN 3.0 NM 1:00");
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_crossing_track_at_a_slant_reads_the_perpendicular_distance_and_time() {
        let ell = wgs84();
        // A stands still. B is 10 NM north and flies south-west (225) at 360 kt (0.1 NM per
        // second). The closing component is 0.1 * cos 45 NM/s and the miss distance is
        // 10 sin 45 = 7.071 NM, reached at 10 cos 45 / 0.1 = 70.71 s.
        let b = north(10.0);
        let (d, t, clamped) =
            min_separation(&ell, (A.0, A.1, 0, 0), (b.0, b.1, 3600, 2250)).unwrap();
        assert!(!clamped);
        assert!((d / NM_M - 7.0711).abs() < 0.01, "{}", d / NM_M);
        assert!((t - 70.711).abs() < 0.2, "{t}");
        // Swapping the roles reverses the relative position and velocity: the same answer.
        let (d2, t2, _) = min_separation(&ell, (b.0, b.1, 3600, 2250), (A.0, A.1, 0, 0)).unwrap();
        assert!((d2 / NM_M - 7.0711).abs() < 0.01, "{}", d2 / NM_M);
        assert!((t2 - 70.711).abs() < 0.2, "{t2}");
    }

    // REQ: OA-DSP-114
    #[test]
    fn the_time_to_approach_is_exact_at_the_cap_and_at_zero_motion() {
        // 3600 m away along the track at 1 m/s: exactly the cap, not over it.
        assert_eq!(approach_time(0.0, 3600.0, 0.0, -1.0), (3600.0, false));
        // One metre farther is over it, and is shown as the cap.
        assert_eq!(approach_time(0.0, 3601.0, 0.0, -1.0), (3600.0, true));
        assert_eq!(approach_time(0.0, 3599.0, 0.0, -1.0), (3599.0, false));
        // Moving apart reads now.
        assert_eq!(approach_time(0.0, 10.0, 0.0, 1.0).0, 0.0);
        // Relative speed squared of exactly 1e-9 (3.1622776601683795e-5 squared) is no motion;
        // the position is far enough that motion would give a time, which is not taken.
        let v = 3.162_277_660_168_379_5e-5_f64;
        assert_eq!(v * v, 1e-9);
        assert_eq!(approach_time(0.0, 1.0, 0.0, -v), (0.0, false));
        // The next float up is motion.
        let v2 = f64::from_bits(v.to_bits() + 1);
        assert!(v2 * v2 > 1e-9);
        assert!(approach_time(0.0, 1.0, 0.0, -v2).0 > 3600.0 - 1.0);
        // Both axes count: 3-4-5 relative motion, 5 m/s, 100 m away abeam on x.
        let (t, _) = approach_time(30.0, 40.0, -3.0, -4.0);
        assert_eq!(t, 10.0);
        let (t, _) = approach_time(-30.0, -40.0, 3.0, 4.0);
        assert_eq!(t, 10.0);
    }

    #[test]
    fn degrees_convert_to_e7_inside_the_globe_and_refuse_outside() {
        assert_eq!(to_e7(180.0), Some(1_800_000_000));
        assert_eq!(to_e7(-180.0), Some(-1_800_000_000));
        assert_eq!(to_e7(179.999_999_9), Some(1_799_999_999));
        assert_eq!(to_e7(180.000_000_2), None);
        assert_eq!(to_e7(-180.000_000_2), None);
        assert_eq!(to_e7(200.0), None);
        assert_eq!(to_e7(f64::INFINITY), None);
        assert_eq!(to_e7(f64::NAN), None);
        assert_eq!(to_e7(0.0), Some(0));
        assert_eq!(to_e7(42.5), Some(425_000_000));
    }

    fn target_at(addr: u32, at: (i32, i32), gs: u16, trk: u16) -> crate::core::traffic::Target {
        use crate::core::traffic::{Target, IDENT_UNKNOWN, MAX_TRAIL, NO_ALT, NO_IDENT, NO_REACQ};
        Target {
            lat_e7: at.0,
            lon_e7: at.1,
            track_ddeg: trk,
            gs_dkt: gs,
            alt_ft: NO_ALT,
            addr,
            ident: NO_IDENT,
            ident_age_s: u32::MAX,
            ident_state: IDENT_UNKNOWN,
            callsign: [0; 8],
            flags: 0,
            vrate_fpm: 0,
            reacq_age_s: NO_REACQ,
            meas_age_s: 0,
            r95_m: f32::NAN,
            trail: [(0, 0); MAX_TRAIL],
            trail_len: 0,
        }
    }

    fn set_of(ts: &[crate::core::traffic::Target]) -> crate::core::traffic::TargetSet {
        use crate::core::traffic::{targets_new, targets_push};
        let mut set = targets_new(ts.len()).unwrap();
        for t in ts {
            targets_push(&mut set, t).unwrap();
        }
        set
    }

    // REQ: OA-DSP-115
    #[test]
    fn a_target_is_found_by_its_own_address_among_others() {
        use crate::core::traffic::targets_columns;
        let set = set_of(&[
            target_at(3, (300_000_000, -870_000_000), 100, 10),
            target_at(1, (410_000_000, -880_000_000), 200, 20),
            target_at(2, (420_000_000, -890_000_000), 300, 30),
        ]);
        let cols = targets_columns(&set);
        let proj = projection_new(A.0, A.1, 20.0, 800, 600, 0).unwrap();
        let ell = wgs84();
        let f = Frame {
            proj: &proj,
            ell: &ell,
            cols: &cols,
        };
        assert_eq!(f.kin(1), Some((410_000_000, -880_000_000, 200, 20)));
        assert_eq!(f.kin(2), Some((420_000_000, -890_000_000, 300, 30)));
        assert_eq!(f.kin(3), Some((300_000_000, -870_000_000, 100, 10)));
        assert_eq!(f.kin(4), None);
        assert_eq!(f.pos(Anchor::Target(2)), Some((420_000_000, -890_000_000)));
        assert_eq!(f.pos(Anchor::Target(4)), None);
    }

    // REQ: OA-DSP-114
    #[test]
    fn tools_that_cannot_be_drawn_are_counted_lost_each_by_one() {
        use crate::core::traffic::targets_columns;
        let b = north(2.0);
        let set = set_of(&[target_at(1, A, 3000, 0), target_at(2, b, 3000, 1800)]);
        let proj = projection_new(A.0, A.1, 20.0, 800, 600, 0).unwrap();
        let mut t = CtlTools::default();
        for c in [
            CtlCommand::Line(Anchor::Target(1), Anchor::Target(99)),
            CtlCommand::Halo(98, 10),
            CtlCommand::Sep(1, 2),
            CtlCommand::Sep(1, 97),
            CtlCommand::Sep(2, 96),
        ] {
            ctl_apply(&mut t, c).unwrap();
        }
        let mut l = list_new(ctl_caps()).unwrap();
        let st = append_ctl_tools(&mut l, &proj, &targets_columns(&set), &t).unwrap();
        assert_eq!(
            st,
            CtlStats {
                lines: 0,
                halos: 0,
                seps: 1,
                lost: 4,
                crowded: 0
            }
        );
    }

    fn readout_of(mid: (i32, i32)) -> Readouts {
        let mut r = Readouts {
            n: 1,
            mid: [(0, 0); MAX_READOUTS],
            text: core::array::from_fn(|_| text_new()),
        };
        r.mid[0] = mid;
        text_push_str(&mut r.text[0], "ABCDEF");
        r
    }

    // The anchor of one candidate place, written out: side gap 6 px each way, rows 18 px apart in
    // the order 0, -1, +1, -2, +2, ..., all 1/16 pixel, the text 5 px above the row.
    fn candidate(mid: (i32, i32), left: bool, k: usize) -> (i32, i32) {
        let offs = [0, -1, 1, -2, 2, -3, 3, -4, 4];
        let x = if left { mid.0 + 96 } else { mid.0 - 96 };
        (x, mid.1 + (offs[k] * 18 - 5) * 16)
    }

    // A candidate place: left side or not, and the row step.
    type Place = (bool, usize);

    fn list_with_blockers(blocked: &[Place], mid: (i32, i32)) -> DisplayList {
        let mut l = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 32,
            text_bytes: 512,
        })
        .unwrap();
        for &(left, k) in blocked {
            let al = if left { ALIGN_LEFT } else { ALIGN_RIGHT };
            push_text(
                &mut l,
                candidate(mid, left, k),
                TEXT_SIZE,
                al,
                palette::TEXT,
                LAYER_CTL,
                "ABCDEF",
            )
            .unwrap();
        }
        l
    }

    fn placed_at(l: &DisplayList, i: usize) -> ((i32, i32), u8) {
        ((l.texts.x[i], l.texts.y[i]), l.texts.align[i])
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_readout_takes_the_nearest_free_row_on_the_left_then_the_right() {
        let mid = (1000, 2000);
        let all_left: Vec<Place> = (0..9).map(|k| (true, k)).collect();
        // (blocked places, the place expected, crowded)
        let cases: Vec<(Vec<Place>, Place, u32)> = vec![
            (vec![], (true, 0), 0),
            (vec![(true, 0)], (true, 1), 0),
            (vec![(true, 0), (true, 1)], (true, 2), 0),
            (all_left.clone(), (false, 0), 0),
            (
                [all_left.clone(), vec![(false, 0), (false, 1)]].concat(),
                (false, 2),
                0,
            ),
        ];
        for (blocked, (left, k), crowded) in cases {
            let mut l = list_with_blockers(&blocked, mid);
            let n = blocked.len();
            let c = place_readouts(&mut l, &readout_of(mid), n).unwrap();
            assert_eq!(c, crowded);
            assert_eq!(l.texts.x.len(), n + 1);
            let want_align = if left { ALIGN_LEFT } else { ALIGN_RIGHT };
            assert_eq!(
                placed_at(&l, n),
                (candidate(mid, left, k), want_align),
                "{blocked:?}"
            );
        }
        // The first coordinates, written as numbers: left of the line's middle by 96, 80 above.
        let mut l = list_with_blockers(&[], mid);
        place_readouts(&mut l, &readout_of(mid), 0).unwrap();
        assert_eq!(placed_at(&l, 0), ((1096, 1920), ALIGN_LEFT));
        let mut l = list_with_blockers(&all_left, mid);
        place_readouts(&mut l, &readout_of(mid), 9).unwrap();
        assert_eq!(placed_at(&l, 9), ((904, 1920), ALIGN_RIGHT));
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_readout_with_no_free_row_is_drawn_at_the_midpoint_and_counted() {
        let mid = (1000, 2000);
        let all: Vec<Place> = (0..9)
            .map(|k| (true, k))
            .chain((0..9).map(|k| (false, k)))
            .collect();
        let mut l = list_with_blockers(&all, mid);
        let c = place_readouts(&mut l, &readout_of(mid), 18).unwrap();
        assert_eq!(c, 1);
        assert_eq!(placed_at(&l, 18), ((1096, 1920), ALIGN_LEFT));
    }

    // REQ: OA-DSP-114
    #[test]
    fn the_rows_tried_run_nearest_first_alternating_up_and_down() {
        let got: Vec<i32> = (0..ROW_STEPS).map(row_offset).collect();
        assert_eq!(got, vec![0, -1, 1, -2, 2, -3, 3, -4, 4]);
    }

    // REQ: OA-DSP-114
    #[test]
    fn boxes_that_only_touch_do_not_meet() {
        let b = |x0, y0, x1, y1| TextBounds { x0, y0, x1, y1 };
        let base = b(0, 0, 10, 10);
        assert!(boxes_meet(&base, &b(5, 5, 15, 15)));
        assert!(boxes_meet(&b(5, 5, 15, 15), &base));
        // One unit of overlap on each edge in turn.
        assert!(boxes_meet(&base, &b(9, 0, 20, 10)));
        assert!(boxes_meet(&base, &b(-9, 0, 1, 10)));
        assert!(boxes_meet(&base, &b(0, 9, 10, 20)));
        assert!(boxes_meet(&base, &b(0, -9, 10, 1)));
        // Edge to edge: no overlap, on each side.
        assert!(!boxes_meet(&base, &b(10, 0, 20, 10)));
        assert!(!boxes_meet(&b(10, 0, 20, 10), &base));
        assert!(!boxes_meet(&base, &b(-10, 0, 0, 10)));
        assert!(!boxes_meet(&b(-10, 0, 0, 10), &base));
        assert!(!boxes_meet(&base, &b(0, 10, 10, 20)));
        assert!(!boxes_meet(&b(0, 10, 10, 20), &base));
        assert!(!boxes_meet(&base, &b(0, -10, 10, 0)));
        assert!(!boxes_meet(&b(0, -10, 10, 0), &base));
    }

    // REQ: OA-DSP-114
    #[test]
    fn the_readout_of_a_line_waits_at_the_midpoint_of_its_ends() {
        let mut l = list_new(ctl_caps()).unwrap();
        let mut out = readout_of((0, 0));
        out.n = 0;
        // Odd and unequal ends: each half truncates before the sum.
        draw_line_text(&mut l, &mut out, (41, 101), (301, 7), text_new()).unwrap();
        assert_eq!(out.n, 1);
        assert_eq!(out.mid[0], (20 + 150, 50 + 3));
        assert_eq!(l.lines.x0.len(), 1);
        draw_line_text(&mut l, &mut out, (-300, 4), (100, -60), text_new()).unwrap();
        assert_eq!(out.mid[1], (-150 + 50, 2 - 30));
        // Each end is halved first, so the sum cannot wrap.
        draw_line_text(&mut l, &mut out, (i32::MAX, 0), (i32::MAX, 0), text_new()).unwrap();
        assert_eq!(out.mid[2].0, i32::MAX - 1);
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_halo_is_a_true_circle_measured_to_its_east_point() {
        use crate::core::traffic::targets_columns;
        // 2 NM across the screen, so a 100 NM ring is far off it and the curve of the parallel
        // shows in the projected east point.
        let proj = projection_new(A.0, A.1, 2.0, 800, 600, 0).unwrap();
        let set = set_of(&[target_at(1, A, 0, 0)]);
        let cols = targets_columns(&set);
        let ell = wgs84();
        let f = Frame {
            proj: &proj,
            ell: &ell,
            cols: &cols,
        };
        // Not the centre: a geodesic from the centre of this projection is a straight radial
        // line, so only an off-centre ring shows the curve.
        let at = north(30.0);
        let here = project(&proj, at.0, at.1).unwrap();
        let metres = 100.0 * NM_M;
        let east = ell
            .direct(latlon(at).unwrap(), 90.0, metres)
            .unwrap()
            .position;
        let p = project(
            &proj,
            to_e7(east.lat()).unwrap(),
            to_e7(east.lon()).unwrap(),
        )
        .unwrap();
        let (dx, dy) = (f64::from(p.0 - here.0), f64::from(p.1 - here.1));
        let want = (dx * dx + dy * dy).sqrt().round() as i32;
        let r = halo_radius16(&f, here, at, metres).unwrap();
        assert!((r - want).abs() <= 1, "{r} {want}");
        // The distance runs over both axes: from a reference point 3000 sixteenths below and
        // 4000 to the right of the east point it is exactly 5000.
        let r5 = halo_radius16(&f, (p.0 - 4000, p.1 - 3000), at, metres).unwrap();
        assert_eq!(r5, 5000);
        let r10 = halo_radius16(&f, (p.0 + 6000, p.1 + 8000), at, metres).unwrap();
        assert_eq!(r10, 10_000);
        // 100 NM at 300 px per 2 NM is 15 000 px (240 000 sixteenths), to a percent.
        assert!((f64::from(r) / 240_000.0 - 1.0).abs() < 0.01, "{r}");
    }

    // REQ: OA-DSP-114
    #[test]
    fn a_ring_too_large_for_the_screen_numbers_is_not_drawn() {
        use crate::core::traffic::targets_columns;
        // 65 536 px square over 0.1 NM: a 100 NM ring is over a billion sixteenths of a pixel,
        // past 2^28, and is refused although it is a finite number.
        let proj = projection_new(A.0, A.1, 0.05, 65_536, 65_536, 0).unwrap();
        let set = set_of(&[target_at(1, A, 0, 0)]);
        let cols = targets_columns(&set);
        let ell = wgs84();
        let f = Frame {
            proj: &proj,
            ell: &ell,
            cols: &cols,
        };
        let here = project(&proj, A.0, A.1).unwrap();
        assert_eq!(halo_radius16(&f, here, A, 100.0 * NM_M), None);
        // 10 NM is a tenth of that and fits: about 1.05e8.
        let r = halo_radius16(&f, here, A, 10.0 * NM_M).unwrap();
        assert!(r > 100_000_000 && r < 110_000_000, "{r}");
    }

    // Derivation: a line needs a target at one end at least; a separation needs two different
    // targets; a separation or a quick look that is already active is accepted and adds nothing,
    // whichever way round a separation is given.
    // REQ: OA-DSP-117
    #[test]
    fn entries_that_name_no_target_or_repeat_one_are_refused_or_taken_once() {
        let mut t = CtlTools::default();
        let point = |lat_e7, lon_e7| Anchor::Point { lat_e7, lon_e7 };
        assert_eq!(
            ctl_apply(&mut t, CtlCommand::Line(point(1, 1), point(2, 2))),
            Err("RBL needs at least one target")
        );
        assert_eq!(
            ctl_apply(&mut t, CtlCommand::Sep(5, 5)),
            Err("SEP needs two different targets")
        );
        ctl_apply(&mut t, CtlCommand::Sep(1, 2)).unwrap();
        ctl_apply(&mut t, CtlCommand::Sep(1, 2)).unwrap();
        assert_eq!(t.seps, vec![(1, 2)]);
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU12\0\0\0")).unwrap();
        ctl_apply(&mut t, CtlCommand::Look(*b"ZAU12\0\0\0")).unwrap();
        assert_eq!(ctl_quick(&t), &[*b"ZAU12\0\0\0"]);
        assert_eq!(ctl_counts(&t), (0, 0, 1, 1));
    }

    // Derivation: a target opposite the centre is not on the chart, and neither is a point past 90
    // degrees of latitude; a line, a halo and a separation that need such a position are each
    // counted lost and draw nothing. A halo of 100 NM on a chart of 0.05 NM to the edge, 65,536
    // pixels square, is 1.05e9 sixteenths of a pixel across, past the 2^28 a radius may be, so it is
    // refused too, while the same halo on the 20 NM chart is drawn.
    // REQ: OA-DSP-114
    #[test]
    fn a_tool_that_needs_a_position_off_the_chart_or_a_radius_past_the_bound_is_lost() {
        use crate::core::traffic::targets_columns;
        let proj = projection_new(A.0, A.1, 20.0, 800, 600, 0).unwrap();
        // The point opposite the centre is not on the chart (`project_rad` refuses a denominator
        // under 1e-6). The chart is conformal on a Gauss sphere, so its longitude is 180 / n degrees
        // away and its latitude near the mirror of the centre's; the first point of a grid of
        // 0.05 degrees about there that the chart refuses is used.
        let near = A.1 + oa_ieee::round(1.8e9 / proj.n) as i32;
        let mut antipode = None;
        'grid: for dlat in -40..=40 {
            for dlon in -40..=40 {
                let at = (-A.0 + dlat * 500_000, near + dlon * 500_000);
                if project(&proj, at.0, at.1).is_none() {
                    antipode = Some(at);
                    break 'grid;
                }
            }
        }
        let antipode = antipode.unwrap();
        let set = set_of(&[target_at(1, A, 3000, 0), target_at(2, antipode, 3000, 0)]);
        let cols = targets_columns(&set);
        let mut t = CtlTools::default();
        for c in [
            CtlCommand::Line(Anchor::Target(1), Anchor::Target(2)),
            CtlCommand::Line(
                Anchor::Target(1),
                Anchor::Point {
                    lat_e7: 900_000_001,
                    lon_e7: 0,
                },
            ),
            CtlCommand::Halo(2, 10),
            CtlCommand::Sep(1, 2),
        ] {
            ctl_apply(&mut t, c).unwrap();
        }
        let mut l = list_new(ctl_caps()).unwrap();
        let st = append_ctl_tools(&mut l, &proj, &cols, &t).unwrap();
        assert_eq!(
            st,
            CtlStats {
                lines: 0,
                halos: 0,
                seps: 0,
                lost: 4,
                crowded: 0
            }
        );
        assert!(l.lines.x0.is_empty() && l.circles.x.is_empty() && l.texts.x.is_empty());

        let mut halo = CtlTools::default();
        ctl_apply(&mut halo, CtlCommand::Halo(1, MAX_HALO_TENTHS)).unwrap();
        let wide = projection_new(A.0, A.1, 0.05, 65_536, 65_536, 0).unwrap();
        let mut l = list_new(ctl_caps()).unwrap();
        let st = append_ctl_tools(&mut l, &wide, &cols, &halo).unwrap();
        assert_eq!((st.halos, st.lost), (0, 1));
        let mut l = list_new(ctl_caps()).unwrap();
        let st = append_ctl_tools(&mut l, &proj, &cols, &halo).unwrap();
        assert_eq!((st.halos, st.lost), (1, 0));
    }
}
