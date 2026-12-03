//! The coast list (**core**, B1, A3): the tracks that have lost surveillance, each by callsign and
//! the time since its last update, in a list at a fixed place on the screen. A track stays listed
//! for [`COAST_LISTED_S`] seconds from its last update; its data block carries `CST` as before.
//!
//! The list is a pure function of the entries the caller supplies. It draws the heading `COAST n`
//! always (a list that says nothing is on the screen and says `COAST 0`), then the
//! [`MAX_COAST_ROWS`] entries with the least time since their last update, oldest last, and
//! `+n MORE` for the rest, so no coasting track is dropped without a count (E6). A track whose
//! time since its update is not known is listed with `--:--`; it cannot be told to have expired.
//!
//! Place: the left edge of the map area, just under the legend strip. Fixed, so a controller learns
//! where to look.

use crate::core::list::{push_text, DisplayError, DisplayList, ListCaps, ALIGN_LEFT};
use crate::core::palette;
use crate::core::profile::{follow_size, TextSizes, TEXT_SIZES_TODAY};
use crate::core::project::Projection;
use crate::core::text::{
    text_clipped, text_new, text_push_char, text_push_dec, text_push_str, text_str, TextBuf,
};
use crate::core::traffic::{ident_text, LAYER_BLOCK};

/// A track stays listed this long after its last update, seconds. 5 minutes is the STARS figure;
/// the figure for ERAM is a GUESS.
pub const COAST_LISTED_S: u32 = 300;
/// Entries drawn; the rest are counted on the last row.
pub const MAX_COAST_ROWS: usize = 8;
/// Pixels from the left edge, and from the top of the map area, to the first row.
const LEFT_PX: i32 = 8;
const TOP_PX: i32 = 8;
const SIZE: u8 = 10;
const PITCH_PX: i32 = 14;
/// Characters of the longest row: eight of callsign, a space and `m:ss` (`99:59`, never more than
/// `5:00` listed, but a time is written whole).
const ROW_BYTES: usize = 24;

/// One track that lost surveillance. Plain data (A1).
// A7.2: cold struct, size guard waived (a few per frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoastEntry {
    /// Callsign, ASCII, NUL or space padded; all NUL when absent.
    pub callsign: [u8; 8],
    /// Aircraft address, shown in hex when there is no callsign or it is in conflict.
    pub addr: u32,
    /// Two callsigns were heard for the address at one instant: the address is shown instead.
    pub callsign_conflict: bool,
    /// Whole seconds since the last update of the track, or `None` when that is not known.
    pub age_s: Option<u32>,
}

/// What a coast list drew. A7.2: cold struct (one per frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoastListStats {
    /// Entries listed (those not past [`COAST_LISTED_S`]).
    pub listed: u32,
    /// Entries shown as rows.
    pub shown: u32,
    /// Entries listed but past the last row, counted on `+n MORE`.
    pub more: u32,
    /// Entries left off because their last update is more than [`COAST_LISTED_S`] ago.
    pub expired: u32,
}

/// Capacity of the list's rows: the heading, [`MAX_COAST_ROWS`] entries and the overflow row.
pub const fn coast_caps() -> ListCaps {
    ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: MAX_COAST_ROWS + 2,
        text_bytes: (MAX_COAST_ROWS + 2) * ROW_BYTES,
    }
}

/// Writes `m:ss` for `age_s` seconds.
fn age_text(b: &mut TextBuf, age_s: Option<u32>) {
    match age_s {
        None => text_push_str(b, "--:--"),
        Some(s) => {
            text_push_dec(b, u64::from(s / 60), 1);
            text_push_char(b, b':');
            text_push_dec(b, u64::from(s % 60), 2);
        }
    }
}

/// The key a row is ordered by: the youngest update first, an unknown time last, then by address
/// so that the order is total.
fn order_key(e: &CoastEntry) -> (u32, u32) {
    (e.age_s.unwrap_or(u32::MAX), e.addr)
}

/// Draws the coast list of `entries` into `l`; `omitted` more tracks that the caller could not
/// hand over for want of room are counted as listed and on `+n MORE`. Allocates nothing. On an
/// error the list is faulted.
pub fn build_coast_list(
    l: &mut DisplayList,
    proj: &Projection,
    entries: &[CoastEntry],
    omitted: u32,
) -> Result<CoastListStats, DisplayError> {
    build_coast_list_with(l, proj, entries, omitted, &TEXT_SIZES_TODAY)
}

/// [`build_coast_list`] with the rows drawn at `sizes.coast_list`, their pitch following the size.
pub fn build_coast_list_with(
    l: &mut DisplayList,
    proj: &Projection,
    entries: &[CoastEntry],
    omitted: u32,
    sizes: &TextSizes,
) -> Result<CoastListStats, DisplayError> {
    let top = i32::try_from(proj.top_inset)
        .unwrap_or(i32::MAX)
        .saturating_add(TOP_PX);
    build_coast_list_at_with(l, entries, omitted, top, sizes)
}

/// Rows the list can draw: the heading, [`MAX_COAST_ROWS`] entries and the overflow row.
pub const COAST_LIST_MAX_DRAWN_ROWS: usize = MAX_COAST_ROWS + 2;
/// Pixels from one row to the next.
pub const COAST_LIST_PITCH_PX: i32 = PITCH_PX;
/// Pixels from the top of the map area to the first row of a list placed under the strip.
pub const COAST_LIST_TOP_PX: i32 = TOP_PX;
/// Pixels from the left edge to the rows.
pub const COAST_LIST_LEFT_PX: i32 = LEFT_PX;
/// Characters of the longest row with at most 99,999 tracks: an entry is at most eight characters,
/// a space and `--:--` (14), and the heading `COAST 99999` and the overflow row `+99999 MORE` are
/// shorter.
pub const COAST_LIST_MAX_CHARS: usize = 14;
/// The size of the row text.
pub const COAST_LIST_SIZE: u8 = SIZE;

/// Pixels from one row to the next at text size `size`: [`COAST_LIST_PITCH_PX`] grown by 7/6 px per
/// size step over [`COAST_LIST_SIZE`] ([`follow_size`]). `None` on overflow.
pub fn coast_list_pitch_px(size: u8) -> Option<u32> {
    follow_size(PITCH_PX.unsigned_abs(), SIZE, size)
}

/// As [`build_coast_list`], with the first row's top at `top_px` pixels from the top of the frame.
pub fn build_coast_list_at(
    l: &mut DisplayList,
    entries: &[CoastEntry],
    omitted: u32,
    top_px: i32,
) -> Result<CoastListStats, DisplayError> {
    build_coast_list_at_with(l, entries, omitted, top_px, &TEXT_SIZES_TODAY)
}

/// [`build_coast_list_at`] with the rows drawn at `sizes.coast_list`.
pub fn build_coast_list_at_with(
    l: &mut DisplayList,
    entries: &[CoastEntry],
    omitted: u32,
    top_px: i32,
    sizes: &TextSizes,
) -> Result<CoastListStats, DisplayError> {
    let size = sizes.coast_list;
    let pitch = coast_list_pitch_px(size)
        .and_then(|p| i32::try_from(p).ok())
        .ok_or(DisplayError::BadView("coast list row pitch overflows"))?;
    let mut stats = CoastListStats {
        listed: omitted,
        ..CoastListStats::default()
    };
    // The rows to show: the least ages, in order, kept by insertion into a small array.
    let mut rows: [Option<CoastEntry>; MAX_COAST_ROWS] = [None; MAX_COAST_ROWS];
    for e in entries {
        if e.age_s.is_some_and(|a| a > COAST_LISTED_S) {
            stats.expired += 1;
            continue;
        }
        stats.listed += 1;
        let mut carry = Some(*e);
        for slot in rows.iter_mut() {
            match (carry, *slot) {
                (Some(c), None) => {
                    *slot = Some(c);
                    carry = None;
                }
                (Some(c), Some(s)) if order_key(&c) < order_key(&s) => {
                    *slot = Some(c);
                    carry = Some(s);
                }
                _ => {}
            }
        }
    }
    let x = LEFT_PX.saturating_mul(16);
    let mut y = top_px.saturating_mul(16);
    let push_row = |l: &mut DisplayList, text: &TextBuf, y: &mut i32| {
        let r = push_text(
            l,
            (x, *y),
            size,
            ALIGN_LEFT,
            palette::TEXT,
            LAYER_BLOCK,
            text_str(text),
        );
        *y = y.saturating_add(pitch.saturating_mul(16));
        r
    };
    let mut t = text_new();
    text_push_str(&mut t, "COAST ");
    text_push_dec(&mut t, u64::from(stats.listed), 0);
    push_row(l, &t, &mut y)?;
    for e in rows.iter().flatten() {
        let mut t = text_new();
        ident_text(&mut t, &e.callsign, e.addr, e.callsign_conflict);
        // Pad the name to eight so the times line up.
        while text_str(&t).len() < 8 {
            text_push_char(&mut t, b' ');
        }
        text_push_char(&mut t, b' ');
        age_text(&mut t, e.age_s);
        if text_clipped(&t) {
            return Err(DisplayError::BadView(
                "coast list row exceeds its text budget",
            ));
        }
        push_row(l, &t, &mut y)?;
        stats.shown += 1;
    }
    stats.more = stats.listed - stats.shown;
    if stats.more > 0 {
        let mut t = text_new();
        text_push_char(&mut t, b'+');
        text_push_dec(&mut t, u64::from(stats.more), 0);
        text_push_str(&mut t, " MORE");
        push_row(l, &t, &mut y)?;
    }
    Ok(stats)
}
