//! The status area (**core**, B1, A3): the time, range, altimeter, filter limits and surveillance
//! state of the picture, and the count of tracks whose ownership is unknown, in a block at a fixed
//! place on the screen: the top right corner just under the legend strip, right-aligned. The rows
//! never move or change number, so a controller learns where to look; a value that is not known
//! is written as dashes, never left out.
//!
//! ```text
//! 1523 07
//! RNG 30 NM
//! ALTIM 29.92
//! FILTER 050-400
//! SURV NORMAL
//! UNOWNED 0
//! ```
//!
//! A pure function of [`StatusAreaInputs`]; it allocates nothing. A full toolbar is not part of it.

use crate::core::list::{push_text, DisplayError, DisplayList, ListCaps, ALIGN_RIGHT};
use crate::core::palette;
use crate::core::profile::{follow_size, TextSizes, TEXT_SIZES_TODAY};
use crate::core::project::Projection;
use crate::core::text::{
    text_clipped, text_new, text_push_char, text_push_dec, text_push_str, text_str, TextBuf,
};
use crate::core::traffic::LAYER_BLOCK;

/// Rows of the area.
pub const STATUS_ROWS: usize = 6;
/// Pixels from the right edge, and from the bottom of the legend strip, to the first row.
const RIGHT_PX: i32 = 8;
const TOP_PX: i32 = 8;
pub const SIZE: u8 = 10;
pub(crate) const PITCH_PX: i32 = 14;
/// Bytes of a row: the longest, `SURV DEGRADED - REPORT TO TECHNICIAN`, is 36.
pub(crate) const ROW_BYTES: usize = 36;

/// How the surveillance picture is doing, as the caller knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurveillanceState {
    /// Every source is fresh.
    Normal,
    /// Something is stale or missing but a picture is shown.
    Degraded,
    /// The picture is frozen or lost. Drawn in the alert colour: it needs attention.
    Failed,
    /// The caller has no information (a replay with no health data): never read as normal.
    Unknown,
}

/// What the area shows. Plain data (A1). A7.2: cold struct (one per frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusAreaInputs {
    /// Seconds of the day (UTC) of the picture, below 86 400; `None` when the time is not known.
    pub utc_seconds_of_day: Option<u32>,
    /// Range in nautical miles, whole.
    pub range_nm: u32,
    /// Altimeter setting in hundredths of an inch of mercury (2992), when known.
    pub altimeter_hundredths: Option<u16>,
    /// The altitude filter in hundreds of feet, low and high. `None` for a side that is open.
    pub filter_low_hundreds: Option<u16>,
    pub filter_high_hundreds: Option<u16>,
    pub surveillance: SurveillanceState,
    /// Tracks drawn with no ownership information.
    pub unowned_tracks: u32,
}

/// Capacity of the area's rows.
pub const fn status_area_caps() -> ListCaps {
    ListCaps {
        lines: 0,
        rects: 0,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: STATUS_ROWS,
        text_bytes: STATUS_ROWS * ROW_BYTES,
    }
}

fn push_hundreds(b: &mut TextBuf, v: Option<u16>) {
    match v {
        Some(v) => text_push_dec(b, u64::from(v), 3),
        None => text_push_str(b, "---"),
    }
}

/// The text of each row, in order.
pub fn status_area_rows(i: &StatusAreaInputs) -> [TextBuf; STATUS_ROWS] {
    let mut rows = [text_new(); STATUS_ROWS];
    let [time, range, altim, filter, surv, unowned] = &mut rows;
    match i.utc_seconds_of_day {
        Some(s) if s < 86_400 => {
            text_push_dec(time, u64::from(s / 3600 * 100 + s / 60 % 60), 4);
            text_push_char(time, b' ');
            text_push_dec(time, u64::from(s % 60), 2);
        }
        _ => text_push_str(time, "---- --"),
    }
    text_push_str(range, "RNG ");
    text_push_dec(range, u64::from(i.range_nm), 0);
    text_push_str(range, " NM");
    text_push_str(altim, "ALTIM ");
    match i.altimeter_hundredths {
        Some(h) => {
            text_push_dec(altim, u64::from(h / 100), 2);
            text_push_char(altim, b'.');
            text_push_dec(altim, u64::from(h % 100), 2);
        }
        None => text_push_str(altim, "--.--"),
    }
    text_push_str(filter, "FILTER ");
    if i.filter_low_hundreds.is_none() && i.filter_high_hundreds.is_none() {
        text_push_str(filter, "NONE");
    } else {
        push_hundreds(filter, i.filter_low_hundreds);
        text_push_char(filter, b'-');
        push_hundreds(filter, i.filter_high_hundreds);
    }
    text_push_str(surv, "SURV ");
    text_push_str(
        surv,
        match i.surveillance {
            SurveillanceState::Normal => "NORMAL",
            SurveillanceState::Degraded => "DEGRADED - REPORT TO TECHNICIAN",
            SurveillanceState::Failed => "FAILED - REPORT TO TECHNICIAN",
            SurveillanceState::Unknown => "--",
        },
    );
    text_push_str(unowned, "UNOWNED ");
    text_push_dec(unowned, u64::from(i.unowned_tracks), 0);
    rows
}

/// Draws the area into `l`. On an error the list is faulted.
pub fn build_status_area(
    l: &mut DisplayList,
    proj: &Projection,
    inputs: &StatusAreaInputs,
) -> Result<(), DisplayError> {
    build_status_area_with(l, proj, inputs, &TEXT_SIZES_TODAY)
}

/// Pixels from one row to the next.
pub const STATUS_AREA_PITCH_PX: i32 = PITCH_PX;
/// Pixels from the right edge to the rows' right end.
pub const STATUS_AREA_RIGHT_PX: i32 = RIGHT_PX;
/// Characters of the longest row with at most 99,999 tracks: the surveillance row
/// `SURV DEGRADED - REPORT TO TECHNICIAN` (36), which is `ROW_BYTES`; `FILTER 123-456` is 14 and
/// `UNOWNED 99999` is 13. A test draws every state at its largest counts and holds the longest
/// row to this.
pub const STATUS_AREA_MAX_CHARS: usize = ROW_BYTES;
/// The most tracks a frame with the area can have, for the row widths above.
pub const STATUS_AREA_MAX_TRACKS: usize = 99_999;
/// The size of the row text.
pub const STATUS_AREA_SIZE: u8 = SIZE;

/// As [`build_status_area`], with the first row's top at `top_px` pixels from the top of the frame.
pub fn build_status_area_at(
    l: &mut DisplayList,
    proj: &Projection,
    inputs: &StatusAreaInputs,
    top_px: i32,
) -> Result<(), DisplayError> {
    build_status_area_placed(l, proj, inputs, top_px, &TEXT_SIZES_TODAY)
}

/// [`build_status_area`] with the rows drawn at `sizes.status_area`.
pub fn build_status_area_with(
    l: &mut DisplayList,
    proj: &Projection,
    inputs: &StatusAreaInputs,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    let top = i32::try_from(proj.top_inset)
        .unwrap_or(i32::MAX)
        .saturating_add(TOP_PX);
    build_status_area_placed(l, proj, inputs, top, sizes)
}

/// [`build_status_area_at`] with the rows drawn at `sizes.status_area`.
pub fn build_status_area_at_with(
    l: &mut DisplayList,
    proj: &Projection,
    inputs: &StatusAreaInputs,
    top_px: i32,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    build_status_area_placed(l, proj, inputs, top_px, sizes)
}

/// The rows at `sizes.status_area` from `top_px` pixels below the top of the frame.
fn build_status_area_placed(
    l: &mut DisplayList,
    proj: &Projection,
    inputs: &StatusAreaInputs,
    top_px: i32,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    let x = i32::try_from(proj.width)
        .unwrap_or(i32::MAX)
        .saturating_sub(RIGHT_PX)
        .saturating_mul(16);
    let mut y = top_px.saturating_mul(16);
    let pitch = follow_size(PITCH_PX as u32, SIZE, sizes.status_area)
        .and_then(|p| i32::try_from(p).ok())
        .ok_or(DisplayError::BadView("status area row pitch overflows"))?;
    for (k, row) in status_area_rows(inputs).iter().enumerate() {
        if text_clipped(row) {
            return Err(DisplayError::BadView(
                "status area row exceeds its text budget",
            ));
        }
        let colour = if k == 4 && inputs.surveillance == SurveillanceState::Failed {
            palette::ALERT
        } else {
            palette::TEXT
        };
        push_text(
            l,
            (x, y),
            sizes.status_area,
            ALIGN_RIGHT,
            colour,
            LAYER_BLOCK,
            text_str(row),
        )?;
        y = y.saturating_add(pitch * 16);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-DSP-122
    #[test]
    fn the_area_has_room_for_its_rows_and_nothing_else() {
        let caps = status_area_caps();
        assert_eq!((caps.texts, caps.text_bytes), (6, 216));
        let drawn = caps.lines + caps.rects + caps.circles + caps.polylines + caps.poly_vertices;
        assert_eq!(drawn, 0);
    }
}
