//! What a frame must hold for the scope's rows at given text sizes (**core**, B1, B2): the width
//! and height each row kind needs, and one check that names the first row a frame cannot hold.
//! Nothing here shrinks, wraps, cuts or overlaps a row: a frame that cannot hold a row is
//! refused, with the row, what it needs and what it was given. Integer arithmetic throughout.
//!
//! Heights are the least frame height at which the row sits whole under the status strip and
//! clear of the rows above it: the legend strip and the status strip first, the status area under
//! the strip, and the rows anchored to the bottom (the ownership line, the safety notes and the
//! traffic notices) clear of the status area. The rows anchored to the bottom may share a height
//! with one another; that is the placement the builders have today.

use crate::core::font::{text_block_bounds_px, text_width_units, CAP_HEIGHT};
use crate::core::list::DisplayError;
use crate::core::profile::{follow_size, TextSizes};
use crate::core::status_strip::{
    regional_status_plan_with, regional_strip_minimum_width_with, RegionalStripProfile,
};

/// A row kind a frame must hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    LegendStrip,
    StatusStrip,
    StatusArea,
    SafetyNotes,
    OwnershipLine,
    TrafficNotices,
    AlertLists,
    CoastList,
}

/// Every row kind, in the order the check reports them.
pub const ROW_KINDS: [RowKind; 8] = [
    RowKind::LegendStrip,
    RowKind::StatusStrip,
    RowKind::StatusArea,
    RowKind::SafetyNotes,
    RowKind::OwnershipLine,
    RowKind::TrafficNotices,
    RowKind::AlertLists,
    RowKind::CoastList,
];

/// The name a refusal gives the row kind.
pub const fn row_name(kind: RowKind) -> &'static str {
    match kind {
        RowKind::LegendStrip => "legend strip",
        RowKind::StatusStrip => "regional status strip",
        RowKind::StatusArea => "status area",
        RowKind::SafetyNotes => "safety notes",
        RowKind::OwnershipLine => "ownership line",
        RowKind::TrafficNotices => "traffic notices",
        RowKind::AlertLists => "alert lists",
        RowKind::CoastList => "coast list",
    }
}

/// What one row kind needs of the frame, pixels.
// A7.2: cold struct, one per check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowNeed {
    pub width_px: u32,
    pub height_px: u32,
}

/// The first row a frame cannot hold, with what it needs and what the frame has, pixels.
// A7.2: cold struct, one per refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowDoesNotFit {
    pub row: &'static str,
    pub needed_width_px: u32,
    pub needed_height_px: u32,
    pub given_width_px: u32,
    pub given_height_px: u32,
}

fn overflow() -> DisplayError {
    DisplayError::BadView("frame requirement overflows")
}

/// Width of `chars` characters at `size`, whole pixels rounded up.
fn text_px(chars: usize, size: u8) -> Result<u32, DisplayError> {
    let w16 = i64::from(text_width_units(chars)) * i64::from(size) * 16 / i64::from(CAP_HEIGHT);
    u32::try_from((w16 + 15) / 16).map_err(|_| overflow())
}

/// Height of one padded text row at `size`, pixels, as the stroke renderer bounds it.
fn row_px(size: u8) -> Result<u32, DisplayError> {
    let b = text_block_bounds_px((0, 0), size, 0, 1, 1, 0);
    u32::try_from(b.y1).map_err(|_| overflow())
}

fn add(a: u32, b: u32) -> Result<u32, DisplayError> {
    a.checked_add(b).ok_or_else(overflow)
}

fn px(v: i32) -> Result<u32, DisplayError> {
    u32::try_from(v).map_err(|_| overflow())
}

/// The bottom of the status area, pixels from the frame top: under the strip, 8 pixels down, six
/// rows at their pitch.
fn status_area_bottom(sizes: &TextSizes, inset: u32) -> Result<u32, DisplayError> {
    let pitch = follow_size(
        u32::try_from(crate::core::status_area::PITCH_PX).map_err(|_| overflow())?,
        crate::core::status_area::SIZE,
        sizes.status_area,
    )
    .ok_or_else(overflow)?;
    let rows = u32::try_from(crate::core::status_area::STATUS_ROWS - 1).map_err(|_| overflow())?;
    let last_top = add(
        add(inset, 8)?,
        pitch.checked_mul(rows).ok_or_else(overflow)?,
    )?;
    add(last_top, row_px(sizes.status_area)?)
}

/// What both alert lists need at their fullest: the conflict-alert list (heading, doubt note and
/// eight rows) and the terrain-alert list side by side at the frame's two edges, each as wide as
/// its longest line, under the strip. The height is the bottom of the last conflict-alert row.
fn alert_lists_need(sizes: &TextSizes, inset: u32) -> Result<RowNeed, DisplayError> {
    use crate::core::alert_list;
    let size = sizes.alert_list;
    let margin = u32::try_from(alert_list::MARGIN_PX).map_err(|_| overflow())?;
    let pitch = alert_list::pitch_px(size).ok_or_else(overflow)?;
    let steps = u32::try_from(alert_list::CA_LINES - 1).map_err(|_| overflow())?;
    let last_top = add(
        add(inset, margin)?,
        pitch.checked_mul(steps).ok_or_else(overflow)?,
    )?;
    let one = add(margin, text_px(alert_list::HEADING_CHARS, size)?)?;
    Ok(RowNeed {
        width_px: add(one, one)?,
        height_px: add(last_top, row_px(size)?)?,
    })
}

/// The coast list at its fullest: the heading, its eight entries and the overflow row, at the left
/// edge 8 px in, as wide as its longest row, its first row 8 px under the strip (where the scope
/// replay places it; the session stands it lower, below the terrain list, and checks that itself).
/// The height is the bottom of the last row.
fn coast_list_need(sizes: &TextSizes, inset: u32) -> Result<RowNeed, DisplayError> {
    use crate::core::coast_list;
    let size = sizes.coast_list;
    let left = u32::try_from(coast_list::COAST_LIST_LEFT_PX).map_err(|_| overflow())?;
    let top = u32::try_from(coast_list::COAST_LIST_TOP_PX).map_err(|_| overflow())?;
    let pitch = coast_list::coast_list_pitch_px(size).ok_or_else(overflow)?;
    let steps = u32::try_from(coast_list::COAST_LIST_MAX_DRAWN_ROWS - 1).map_err(|_| overflow())?;
    let last_top = add(
        add(inset, top)?,
        pitch.checked_mul(steps).ok_or_else(overflow)?,
    )?;
    Ok(RowNeed {
        width_px: add(left, text_px(coast_list::COAST_LIST_MAX_CHARS, size)?)?,
        height_px: add(last_top, row_px(size)?)?,
    })
}

/// What `kind` needs of the frame at `sizes`.
pub fn row_need(
    kind: RowKind,
    sizes: &TextSizes,
    strip: RegionalStripProfile,
) -> Result<RowNeed, DisplayError> {
    let plan = regional_status_plan_with(sizes)?;
    let inset = plan.top_inset_px();
    // Pixels from the frame top that the status area and everything above it take.
    let top_stack = status_area_bottom(sizes, inset)?;
    match kind {
        RowKind::LegendStrip => Ok(RowNeed {
            width_px: crate::core::scene::legend_min_width_px(sizes),
            height_px: crate::core::scene::legend_strip_px(sizes)?,
        }),
        RowKind::StatusStrip => Ok(RowNeed {
            width_px: regional_strip_minimum_width_with(strip, sizes)?,
            height_px: plan.minimum_frame_height_with_selection()?,
        }),
        RowKind::StatusArea => Ok(RowNeed {
            width_px: add(
                8,
                text_px(crate::core::status_area::ROW_BYTES, sizes.status_area)?,
            )?,
            height_px: top_stack,
        }),
        RowKind::SafetyNotes => {
            let from_bottom = crate::core::safety::note_from_bottom(
                crate::core::safety::NOT_PROVIDED_ROW,
                sizes.note,
            )?;
            Ok(RowNeed {
                // The not-provided line is at most 66 bytes; it starts 8 pixels in.
                width_px: add(
                    8,
                    text_px(crate::core::safety::not_provided_max_chars(), sizes.note)?,
                )?,
                height_px: add(top_stack, px(from_bottom)?)?,
            })
        }
        RowKind::OwnershipLine => Ok(RowNeed {
            width_px: add(
                8,
                text_px(
                    crate::core::ownership::OWNERSHIP_TEXT_BYTES,
                    sizes.ownership,
                )?,
            )?,
            height_px: add(
                top_stack,
                px(crate::core::ownership::from_bottom_px(sizes.ownership)?)?,
            )?,
        }),
        RowKind::AlertLists => alert_lists_need(sizes, inset),
        RowKind::CoastList => coast_list_need(sizes, inset),
        RowKind::TrafficNotices => {
            let from_bottom = crate::core::traffic::notice_from_bottom(1, sizes.traffic_notice)?;
            Ok(RowNeed {
                width_px: add(
                    8,
                    text_px(crate::core::traffic::NOTICE_MAX_CHARS, sizes.traffic_notice)?,
                )?,
                height_px: add(top_stack, px(from_bottom)?)?,
            })
        }
    }
}

/// `Some` with what the row needs and what it was given when a frame of `width` by `height`
/// cannot hold `kind`, else `None`.
pub fn row_does_not_fit(
    kind: RowKind,
    sizes: &TextSizes,
    strip: RegionalStripProfile,
    width: u32,
    height: u32,
) -> Result<Option<RowDoesNotFit>, DisplayError> {
    let need = row_need(kind, sizes, strip)?;
    Ok(
        (width < need.width_px || height < need.height_px).then_some(RowDoesNotFit {
            row: row_name(kind),
            needed_width_px: need.width_px,
            needed_height_px: need.height_px,
            given_width_px: width,
            given_height_px: height,
        }),
    )
}

/// The first row (in [`ROW_KINDS`] order) that a frame of `width` by `height` cannot hold, or
/// `None` when it holds them all. A frame is refused for the first row whose width or height it
/// is under; nothing is shrunk to make it fit.
pub fn first_row_that_does_not_fit(
    sizes: &TextSizes,
    strip: RegionalStripProfile,
    width: u32,
    height: u32,
) -> Result<Option<RowDoesNotFit>, DisplayError> {
    for kind in ROW_KINDS {
        if let Some(refusal) = row_does_not_fit(kind, sizes, strip, width, height)? {
            return Ok(Some(refusal));
        }
    }
    Ok(None)
}

/// The least frame, width and height, that holds every row kind: the largest need of each.
pub fn frame_minimum(
    sizes: &TextSizes,
    strip: RegionalStripProfile,
) -> Result<RowNeed, DisplayError> {
    let mut most = RowNeed {
        width_px: 0,
        height_px: 0,
    };
    for kind in ROW_KINDS {
        let need = row_need(kind, sizes, strip)?;
        most.width_px = most.width_px.max(need.width_px);
        most.height_px = most.height_px.max(need.height_px);
    }
    Ok(most)
}
