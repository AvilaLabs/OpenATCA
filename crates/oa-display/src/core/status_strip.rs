//! Shared renderer-owned plan for the regional top status strip (**core**, B1/B2).
//!
//! Rows are stable across frames, including when a family or operator console is empty. Every
//! row uses the stroke renderer's padded text bounds; the strip inset is the bottom of the final
//! reserved row rather than a separately copied baseline.

use crate::core::font::{text_block_bounds_px, TextBounds};
use crate::core::interaction::preflight_text_room;
use crate::core::list::{push_text, DisplayError, DisplayList, ALIGN_LEFT};
use crate::core::palette;
use crate::core::text::{
    text_clipped, text_new, text_push_char, text_push_dec, text_push_str, text_str, TextBuf,
};

const STRIP_FIRST_ANCHOR_PX: i32 = crate::core::scene::LEGEND_STRIP_PX as i32 + 2;
const STRIP_X_PX: i32 = 8;
const STRIP_LAYER: u8 = 15;
const MODE_ROW_SIZE: u8 = 7;
const ALERT_ROW_SIZE: u8 = 10;
const SAFETY_ROW_SIZE: u8 = 8;
const DATA_BLOCK_NOTICE_SIZE: u8 = 8;
const STRIP_ROW_PITCH_PX: u32 = 14;
const SAFETY_ROW_PITCH_PX: u32 = 12;
const NOTICE_ROW_PITCH_PX: u32 = 10;
const CONSOLE_ROW_PITCH_PX: u32 = 9;
const MODE_ROW_MAX_CHARS: usize = 64;
const CONSOLE_ROW_CHARS: usize = 64;
const MAX_CONSOLE_BYTES: usize = CONSOLE_ROW_CHARS * 2;
const HEADING_ROW_MAX_CHARS: usize = crate::core::text::TEXT_BYTES;
const SAFETY_ROW_MAX_CHARS: usize = crate::core::text::TEXT_BYTES;
const MAX_DECIMAL_U64_DIGITS: usize = 20;
const OVERFLOW_ROW_MAX_CHARS: usize = "MSAW +".len()
    + MAX_DECIMAL_U64_DIGITS
    + " NOT SHOWN".len()
    + " (".len()
    + MAX_DECIMAL_U64_DIGITS
    + " WARNING)".len();
const DATA_BLOCK_NOTICE_MAX_CHARS: usize = 64;
/// Characters the track-loss row holds: its padded right edge, 6 + 96 * 8 + 4, is the 778-pixel
/// width the reserved header already needs, so the row never widens the frame.
const TRACK_LOSS_MAX_CHARS: usize = 96;
/// Left edge of the probe notice, right of the longest mode label (54 characters end at pixel
/// 388). The notice's padded right edge, 448 + 2 + 41 * 7 = 737, is inside the 778-pixel profile
/// width.
const PROBE_NOTICE_X_PX: i32 = 448;
const PROBE_NOTICE_MAX_CHARS: usize = 41;

/// One stable row in the composed regional status band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusStripRow {
    Mode,
    MsawHeading,
    FinalHeading,
    Safety(usize),
    MsawOverflow,
    FinalOverflow,
    DataBlockOmitted,
    /// The tracks the nets or the scope did not see and the alerting tracks lost: its own row, as
    /// the data-block row also carries the `NOT PROVIDED` line and the data age.
    TrackLoss,
    /// The conflict probe's degraded and unloaded-airspace notice, in the mode row's free right
    /// part: the track-loss row has no room left for it.
    ProbeNotice,
    Console(usize),
}

/// One of the three mode labels the regional runtime can publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionalOperatorMode {
    FlightDataOnly,
    Surveillance,
    SurveillanceLost,
}

pub const fn regional_operator_mode_label(mode: RegionalOperatorMode) -> &'static str {
    match mode {
        RegionalOperatorMode::FlightDataOnly => "MODE FLIGHT DATA ONLY | FUSION OFF",
        RegionalOperatorMode::Surveillance => "MODE SURVEILLANCE | FUSION OFF",
        RegionalOperatorMode::SurveillanceLost => {
            "MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF"
        }
    }
}

/// Capacity limits that determine which status-strip rows a regional profile can emit.
// A7.2: cold admission description, consumed once at profile construction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalStripProfile {
    pub max_data_blocks: usize,
    pub msaw_marker_budget: Option<usize>,
    pub final_monitor_marker_budget: Option<usize>,
}

/// Renderer-owned widths and family allocations for one regional strip profile.
/// Budgets are computed here with the width envelope, so consumers reuse the same result.
// A7.2: cold struct, size guard waived (one-shot validated admission result).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalStripRequirements {
    minimum_width_px: u32,
    msaw_budget: Option<crate::core::alert_markers::AlertRenderBudget>,
    final_monitor_budget: Option<crate::core::alert_markers::AlertRenderBudget>,
}

impl RegionalStripRequirements {
    pub const fn minimum_width_px(self) -> u32 {
        self.minimum_width_px
    }

    pub const fn msaw_budget(self) -> Option<crate::core::alert_markers::AlertRenderBudget> {
        self.msaw_budget
    }

    pub const fn final_monitor_budget(
        self,
    ) -> Option<crate::core::alert_markers::AlertRenderBudget> {
        self.final_monitor_budget
    }
}

/// Pixel placement and draw style for one status row. Coordinates use whole canvas pixels.
// D5: prepared renderer geometry; methods query the privately constructed row reservation.
// A7.2: cold struct, size guard waived (one of ten fixed renderer configuration rows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusStripPlacement {
    x_px: i32,
    y_px: i32,
    size: u8,
    pitch_px: u32,
    colour: u8,
    layer: u8,
    bounds: TextBounds,
    max_chars: usize,
}

impl StatusStripPlacement {
    pub const fn x_px(&self) -> i32 {
        self.x_px
    }

    pub const fn y_px(&self) -> i32 {
        self.y_px
    }

    pub const fn size(&self) -> u8 {
        self.size
    }

    pub const fn pitch_px(&self) -> u32 {
        self.pitch_px
    }

    pub const fn colour(&self) -> u8 {
        self.colour
    }

    pub const fn layer(&self) -> u8 {
        self.layer
    }

    pub const fn max_chars(&self) -> usize {
        self.max_chars
    }

    pub const fn reserved_bounds(&self) -> TextBounds {
        self.bounds
    }

    /// Conservative bounds for the actual row text, using the renderer's font and padding.
    pub fn bounds_for(&self, text: &str) -> Result<TextBounds, DisplayError> {
        if text.len() > self.max_chars || !text.is_ascii() {
            return Err(DisplayError::BadView(
                "status row text exceeds its renderer reservation",
            ));
        }
        Ok(text_block_bounds_px(
            (self.x_px * 16, self.y_px * 16),
            self.size,
            ALIGN_LEFT,
            text.chars().count(),
            1,
            self.pitch_px,
        ))
    }
}

/// Fixed row geometry for a complete regional status band.
// D5: renderer layout subsystem; methods query its precomputed, privately constructed geometry.
// A7.2: cold struct, size guard waived (one bounded layout configuration per presentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalStatusPlan {
    mode: StatusStripPlacement,
    msaw_heading: StatusStripPlacement,
    final_heading: StatusStripPlacement,
    safety: [StatusStripPlacement; 2],
    msaw_overflow: StatusStripPlacement,
    final_overflow: StatusStripPlacement,
    data_block_omitted: StatusStripPlacement,
    track_loss: StatusStripPlacement,
    probe_notice: StatusStripPlacement,
    console: [StatusStripPlacement; 2],
    top_inset_px: u32,
}

impl RegionalStatusPlan {
    /// Look up a row placement. Safety and console indices outside the fixed row count return None.
    pub fn row(&self, row: StatusStripRow) -> Option<StatusStripPlacement> {
        match row {
            StatusStripRow::Mode => Some(self.mode),
            StatusStripRow::MsawHeading => Some(self.msaw_heading),
            StatusStripRow::FinalHeading => Some(self.final_heading),
            StatusStripRow::Safety(index) => self.safety.get(index).copied(),
            StatusStripRow::MsawOverflow => Some(self.msaw_overflow),
            StatusStripRow::FinalOverflow => Some(self.final_overflow),
            StatusStripRow::DataBlockOmitted => Some(self.data_block_omitted),
            StatusStripRow::TrackLoss => Some(self.track_loss),
            StatusStripRow::ProbeNotice => Some(self.probe_notice),
            StatusStripRow::Console(index) => self.console.get(index).copied(),
        }
    }

    /// Bottom of the complete reserved strip, in canvas pixels.
    pub const fn top_inset_px(&self) -> u32 {
        self.top_inset_px
    }

    /// Minimum frame height that permits selected-target status below this strip.
    pub fn minimum_frame_height_with_selection(&self) -> Result<u32, DisplayError> {
        crate::core::interaction::minimum_frame_height_with_selection(self.top_inset_px)
    }

    /// Minimum canvas width for the supplied mode and console text, including the right margin.
    pub fn minimum_width_for_operator_rows(
        &self,
        mode: &str,
        console: &str,
    ) -> Result<u32, DisplayError> {
        let rows = regional_operator_rows(mode, console)?;
        let mut right = 0i32;
        let mode_row = self
            .row(StatusStripRow::Mode)
            .ok_or(DisplayError::BadView("regional mode row is unavailable"))?;
        right = right.max(mode_row.bounds_for(text_str(&rows.mode))?.x1);
        let console_rows = rows
            .console
            .get(..rows.console_count)
            .ok_or(DisplayError::BadView(
                "regional console row count is invalid",
            ))?;
        for (index, row_text) in console_rows.iter().enumerate() {
            let placement = self
                .row(StatusStripRow::Console(index))
                .ok_or(DisplayError::BadView("regional console row is unavailable"))?;
            right = right.max(placement.bounds_for(text_str(row_text))?.x1);
        }
        u32::try_from(
            right
                .checked_add(8)
                .ok_or(DisplayError::BadView("regional operator width overflows"))?,
        )
        .map_err(|_| DisplayError::BadView("regional operator width is unrepresentable"))
    }
}

/// Mode and optional console lines prepared by the same plan that positions them.
// A7.2: cold struct, size guard waived (one bounded operator-text packet per presentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalOperatorRows {
    pub mode: TextBuf,
    pub console: [TextBuf; 2],
    pub console_count: usize,
}

// A7.2: cold struct, size guard waived (fixed style parameters used while constructing the plan).
#[derive(Clone, Copy)]
struct RowStyle {
    size: u8,
    pitch_px: u32,
    colour: u8,
    max_chars: usize,
}

fn placement_at(y_px: i32, style: RowStyle) -> Result<StatusStripPlacement, DisplayError> {
    placement_at_x(STRIP_X_PX, y_px, style)
}

fn placement_at_x(
    x_px: i32,
    y_px: i32,
    style: RowStyle,
) -> Result<StatusStripPlacement, DisplayError> {
    let anchor = (x_px * 16, y_px * 16);
    let bounds = text_block_bounds_px(
        anchor,
        style.size,
        ALIGN_LEFT,
        style.max_chars,
        1,
        style.pitch_px,
    );
    Ok(StatusStripPlacement {
        x_px,
        y_px,
        size: style.size,
        pitch_px: style.pitch_px,
        colour: style.colour,
        layer: STRIP_LAYER,
        bounds,
        max_chars: style.max_chars,
    })
}

fn next_anchor(placement: StatusStripPlacement) -> Result<i32, DisplayError> {
    placement
        .bounds
        .y1
        .checked_add(2)
        .ok_or(DisplayError::BadView("status strip row position overflows"))
}

/// Build the stable regional strip plan and derive its map inset from padded text rectangles.
pub fn regional_status_plan() -> Result<RegionalStatusPlan, DisplayError> {
    let mode_style = RowStyle {
        size: MODE_ROW_SIZE,
        pitch_px: STRIP_ROW_PITCH_PX,
        colour: palette::TEXT,
        max_chars: MODE_ROW_MAX_CHARS,
    };
    let alert_style = RowStyle {
        size: ALERT_ROW_SIZE,
        pitch_px: STRIP_ROW_PITCH_PX,
        colour: palette::ALERT,
        max_chars: HEADING_ROW_MAX_CHARS,
    };
    let safety_style = RowStyle {
        size: SAFETY_ROW_SIZE,
        pitch_px: SAFETY_ROW_PITCH_PX,
        colour: palette::ALERT,
        max_chars: SAFETY_ROW_MAX_CHARS,
    };
    let overflow_style = RowStyle {
        max_chars: OVERFLOW_ROW_MAX_CHARS,
        ..alert_style
    };
    let notice_style = RowStyle {
        size: DATA_BLOCK_NOTICE_SIZE,
        pitch_px: NOTICE_ROW_PITCH_PX,
        colour: palette::ALERT,
        max_chars: DATA_BLOCK_NOTICE_MAX_CHARS,
    };
    let console_style = RowStyle {
        pitch_px: CONSOLE_ROW_PITCH_PX,
        ..mode_style
    };
    let track_loss_style = RowStyle {
        max_chars: TRACK_LOSS_MAX_CHARS,
        ..notice_style
    };
    let mut y = STRIP_FIRST_ANCHOR_PX;
    let mode = placement_at(y, mode_style)?;
    y = next_anchor(mode)?;
    let msaw_heading = placement_at(y, alert_style)?;
    y = next_anchor(msaw_heading)?;
    let final_heading = placement_at(y, alert_style)?;
    y = next_anchor(final_heading)?;
    let safety_first = placement_at(y, safety_style)?;
    y = next_anchor(safety_first)?;
    let safety_second = placement_at(y, safety_style)?;
    y = next_anchor(safety_second)?;
    let msaw_overflow = placement_at(y, overflow_style)?;
    y = next_anchor(msaw_overflow)?;
    let final_overflow = placement_at(y, overflow_style)?;
    y = next_anchor(final_overflow)?;
    let data_block_omitted = placement_at(y, notice_style)?;
    y = next_anchor(data_block_omitted)?;
    let probe_notice = placement_at_x(
        PROBE_NOTICE_X_PX,
        STRIP_FIRST_ANCHOR_PX,
        RowStyle {
            max_chars: PROBE_NOTICE_MAX_CHARS,
            colour: palette::ALERT,
            ..mode_style
        },
    )?;
    let track_loss = placement_at(y, track_loss_style)?;
    y = next_anchor(track_loss)?;
    let console_first = placement_at(y, console_style)?;
    y = next_anchor(console_first)?;
    let console_second = placement_at(y, console_style)?;
    let top_inset_px = u32::try_from(console_second.bounds.y1)
        .map_err(|_| DisplayError::BadView("status strip inset is unrepresentable"))?;
    Ok(RegionalStatusPlan {
        mode,
        msaw_heading,
        final_heading,
        safety: [safety_first, safety_second],
        msaw_overflow,
        final_overflow,
        data_block_omitted,
        track_loss,
        probe_notice,
        console: [console_first, console_second],
        top_inset_px,
    })
}

/// The probe notice for a degraded conflict probe and/or special-use volumes the session did not
/// load; `None` when neither holds. Each part is a state, not a count: the counts are published
/// with the probe cycle.
pub const fn probe_notice_text(degraded: bool, sua_not_loaded: bool) -> Option<&'static str> {
    match (degraded, sua_not_loaded) {
        (true, true) => Some("PROBE DEGRADED | SUA NOT LOADED"),
        (true, false) => Some("PROBE DEGRADED"),
        (false, true) => Some("SUA NOT LOADED"),
        (false, false) => None,
    }
}

/// Render the exact data-block omission text used both by profile admission and presentation.
pub fn data_block_notice_text(count: usize) -> Result<TextBuf, DisplayError> {
    counted_notice("DATA BLOCK +", count, " NOT PLACED")
}

/// The notice for `count` data blocks placed shortened (speed and Mode A line dropped). It joins
/// the track-loss row, because the data-block row has no room for a second count beside the
/// `NOT PROVIDED` line and the data age.
pub fn declutter_notice_text(count: usize) -> Result<TextBuf, DisplayError> {
    counted_notice("DATA BLOCK +", count, " DECLUTTERED")
}

fn counted_notice(head: &str, count: usize, tail: &str) -> Result<TextBuf, DisplayError> {
    let count = u64::try_from(count).map_err(|_| DisplayError::TooLarge {
        what: "data-block notice count",
        requested: u128::MAX,
        limit: u64::MAX as u128,
    })?;
    let mut text = text_new();
    text_push_str(&mut text, head);
    text_push_dec(&mut text, count, 0);
    text_push_str(&mut text, tail);
    if text_clipped(&text) {
        return Err(DisplayError::BadView(
            "data-block notice exceeds its renderer reservation",
        ));
    }
    Ok(text)
}

/// Calculate the padded width and alert-list budgets for one regional profile together.
///
/// Safety strings are produced and measured by the safety renderer. Operator labels use their
/// three runtime enum values and the actual 128-byte splitter. Optional alert families use their
/// heading/partial/overflow formatter once; consumers reuse those exact allocation results.
pub fn regional_strip_requirements(
    profile: RegionalStripProfile,
) -> Result<RegionalStripRequirements, DisplayError> {
    let plan = regional_status_plan()?;
    let notice = plan
        .row(StatusStripRow::DataBlockOmitted)
        .ok_or(DisplayError::BadView(
            "data-block notice row is unavailable",
        ))?;
    let notice_text = data_block_notice_text(profile.max_data_blocks)?;
    let notice_bounds = notice.bounds_for(text_str(&notice_text))?;
    let mut maximum = u32::try_from(notice_bounds.x1)
        .map_err(|_| DisplayError::BadView("status row right edge is invalid"))?;
    maximum = maximum.max(crate::core::safety::reserved_header_maximum_width(&plan)?);
    // The track-loss row: anything it accepts fits inside its reserved right edge.
    let track_loss = plan
        .row(StatusStripRow::TrackLoss)
        .ok_or(DisplayError::BadView("track-loss row is unavailable"))?;
    let track_loss_right = u32::try_from(track_loss.reserved_bounds().x1)
        .map_err(|_| DisplayError::BadView("status row right edge is invalid"))?;
    maximum = maximum.max(track_loss_right);
    let probe_notice = plan
        .row(StatusStripRow::ProbeNotice)
        .ok_or(DisplayError::BadView("probe notice row is unavailable"))?;
    maximum = maximum.max(
        u32::try_from(probe_notice.reserved_bounds().x1)
            .map_err(|_| DisplayError::BadView("status row right edge is invalid"))?,
    );

    let mut maximum_console = text_new();
    for _ in 0..MAX_CONSOLE_BYTES {
        text_push_char(&mut maximum_console, b' ');
    }
    if text_clipped(&maximum_console) {
        return Err(DisplayError::BadView(
            "maximum operator console is unrepresentable",
        ));
    }
    let console = text_str(&maximum_console);
    for mode in [
        RegionalOperatorMode::FlightDataOnly,
        RegionalOperatorMode::Surveillance,
        RegionalOperatorMode::SurveillanceLost,
    ] {
        let width =
            plan.minimum_width_for_operator_rows(regional_operator_mode_label(mode), console)?;
        maximum = maximum.max(width);
    }

    let msaw_budget = if let Some(marker_budget) = profile.msaw_marker_budget {
        let budget = crate::core::alert_markers::alert_render_budget(
            crate::core::alert_markers::AlertRenderKind::Msaw,
            marker_budget,
        )?;
        maximum = maximum.max(budget.minimum_width_px);
        Some(budget)
    } else {
        None
    };
    let final_monitor_budget = if let Some(marker_budget) = profile.final_monitor_marker_budget {
        let budget = crate::core::alert_markers::alert_render_budget(
            crate::core::alert_markers::AlertRenderKind::FinalMonitor { degraded: true },
            marker_budget,
        )?;
        maximum = maximum.max(budget.minimum_width_px);
        Some(budget)
    } else {
        None
    };
    Ok(RegionalStripRequirements {
        minimum_width_px: maximum,
        msaw_budget,
        final_monitor_budget,
    })
}

/// Maximum padded right edge of every status row the regional profile can emit.
///
/// This compatibility wrapper preserves the width-only API; composition users should retain
/// [`regional_strip_requirements`] when they also need the alert allocations.
pub fn regional_strip_minimum_width(profile: RegionalStripProfile) -> Result<u32, DisplayError> {
    Ok(regional_strip_requirements(profile)?.minimum_width_px())
}

/// Validate and split operator text according to the reserved mode/console row widths.
pub fn regional_operator_rows(
    mode: &str,
    console: &str,
) -> Result<RegionalOperatorRows, DisplayError> {
    if mode.is_empty()
        || mode.len() > MODE_ROW_MAX_CHARS
        || !mode.bytes().all(|byte| (32..=126).contains(&byte))
        || console.len() > MAX_CONSOLE_BYTES
        || !console.bytes().all(|byte| (32..=126).contains(&byte))
    {
        return Err(DisplayError::BadView("regional operator text is invalid"));
    }
    let mut mode_text = text_new();
    text_push_str(&mut mode_text, mode);
    if text_clipped(&mode_text) {
        return Err(DisplayError::BadView("regional mode row is too long"));
    }
    let mut rows = [text_new(); 2];
    let mut count = 0usize;
    for (index, bytes) in console.as_bytes().chunks(CONSOLE_ROW_CHARS).enumerate() {
        let row = rows
            .get_mut(index)
            .ok_or(DisplayError::BadView("regional console row count exceeded"))?;
        let line = core::str::from_utf8(bytes)
            .map_err(|_| DisplayError::BadView("regional console encoding is invalid"))?;
        text_push_str(row, line);
        if text_clipped(row) {
            return Err(DisplayError::BadView("regional console row is too long"));
        }
        count += 1;
    }
    Ok(RegionalOperatorRows {
        mode: mode_text,
        console: rows,
        console_count: count,
    })
}

/// Append the actual operator rows with the plan's sole style and coordinate source.
pub fn append_regional_operator_rows(
    list: &mut DisplayList,
    plan: &RegionalStatusPlan,
    mode: &str,
    console: &str,
) -> Result<(), DisplayError> {
    let rows = regional_operator_rows(mode, console)?;
    let selected_rows = rows
        .console
        .get(..rows.console_count)
        .ok_or(DisplayError::BadView(
            "regional console row count is invalid",
        ))?;
    let byte_count = selected_rows
        .iter()
        .try_fold(text_str(&rows.mode).len(), |sum, row| {
            sum.checked_add(text_str(row).len())
        });
    let byte_count = byte_count.ok_or(DisplayError::TooLarge {
        what: "regional operator text bytes",
        requested: u128::MAX,
        limit: list.caps.text_bytes as u128,
    })?;
    preflight_text_room(list, rows.console_count + 1, byte_count)?;
    push_placement_text(list, plan.row(StatusStripRow::Mode), text_str(&rows.mode))?;
    for (index, row) in selected_rows.iter().enumerate() {
        push_placement_text(
            list,
            plan.row(StatusStripRow::Console(index)),
            text_str(row),
        )?;
    }
    Ok(())
}

fn push_placement_text(
    list: &mut DisplayList,
    placement: Option<StatusStripPlacement>,
    text: &str,
) -> Result<(), DisplayError> {
    let placement = placement.ok_or(DisplayError::BadView("regional status row is unavailable"))?;
    placement.bounds_for(text)?;
    push_text(
        list,
        (placement.x_px * 16, placement.y_px * 16),
        placement.size,
        ALIGN_LEFT,
        placement.colour,
        placement.layer,
        text,
    )
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;

    // Mutation: omitting the safety writer or reserving only a fixed sentinel width admits a
    // rendered strip narrower than the formatter's reachable maximum line.
    // REQ: OA-REG-020
    #[test]
    fn profile_width_covers_reachable_safety_text_and_rejects_unrenderable_family_budgets() {
        let profile = RegionalStripProfile {
            max_data_blocks: 4096,
            msaw_marker_budget: None,
            final_monitor_marker_budget: None,
        };
        // Independently measured from the 96-character degraded net line at x=8, size=8,
        // with the renderer's two-pixel font padding. Inhibition count is bounded by its table.
        let safety_right_edge_px = 6 + 96 * 8 + 4;
        assert_eq!(
            regional_strip_minimum_width(profile).unwrap(),
            safety_right_edge_px
        );
        let no_families = regional_strip_requirements(profile).unwrap();
        assert_eq!(no_families.minimum_width_px(), safety_right_edge_px);
        assert_eq!(no_families.msaw_budget(), None);
        assert_eq!(no_families.final_monitor_budget(), None);

        let maximum_final = RegionalStripProfile {
            final_monitor_marker_budget: Some(crate::core::alert_markers::MAX_ALERT_MARKERS),
            ..profile
        };
        // The retained final-family budget conservatively probes a 77-character heading
        // envelope at size10: x8 + 770px + 2px padding. It exceeds the safety floor by2px.
        assert_eq!(regional_strip_minimum_width(maximum_final).unwrap(), 780);
        let mixed = RegionalStripProfile {
            msaw_marker_budget: Some(3),
            final_monitor_marker_budget: Some(5),
            ..profile
        };
        let requirements = regional_strip_requirements(mixed).unwrap();
        // These small budgets keep all heading counts to one digit. Even the exact u64 MSAW
        // overflow row is narrower than the independently measured 778px safety envelope.
        assert_eq!(requirements.minimum_width_px(), safety_right_edge_px);
        let msaw = requirements
            .msaw_budget()
            .expect("MSAW allocation is present");
        assert_eq!(msaw.circles, 6);
        // One dashed ring of 12 dashes per marker for doubt, MSAW only.
        assert_eq!(msaw.lines, 3 * 12);
        assert_eq!(msaw.texts, 5);
        let final_monitor = requirements
            .final_monitor_budget()
            .expect("final allocation is present");
        assert_eq!(final_monitor.circles, 10);
        assert_eq!(final_monitor.lines, 0);
        assert_eq!(final_monitor.texts, 7);

        let invalid_final = RegionalStripProfile {
            final_monitor_marker_budget: Some(crate::core::alert_markers::MAX_ALERT_MARKERS + 1),
            ..profile
        };
        assert!(regional_strip_minimum_width(invalid_final).is_err());
        assert!(regional_strip_requirements(invalid_final).is_err());

        let invalid_family = RegionalStripProfile {
            msaw_marker_budget: Some(crate::core::alert_markers::MAX_ALERT_MARKERS + 1),
            ..profile
        };
        assert!(regional_strip_minimum_width(invalid_family).is_err());
        assert!(regional_strip_requirements(invalid_family).is_err());
    }

    // Mutation: changing the shared omission formatter can make admission and the presenter
    // disagree about the actual status string or its maximum-count extent.
    // REQ: OA-REG-020
    #[test]
    fn data_block_notice_formats_the_actual_count_for_append_and_admission() {
        let count = 4096usize;
        let notice = data_block_notice_text(count).unwrap();
        let expected = format!("DATA BLOCK +{count} NOT PLACED");
        assert_eq!(text_str(&notice), expected);
        let plan = regional_status_plan().unwrap();
        let placement = plan.row(StatusStripRow::DataBlockOmitted).unwrap();
        let bounds = placement.bounds_for(text_str(&notice)).unwrap();
        let independent_notice_chars = expected.chars().count();
        assert_eq!(independent_notice_chars, 27);
        assert_eq!(bounds.x0, 6);
        assert_eq!(bounds.x1, 6 + 27 * 8 + 4);
    }

    // Derivation: the regional session's tracks-not-shown, lost-alert-track and declutter notices
    // share the track-loss row, below the data-block row (which also carries the `NOT PROVIDED`
    // line and the data age, so nothing else may be written there). The longest the session writes
    // is "TRACKS NOT SHOWN 4294967295" (27) + " | " (3) + "ALERT TRACK LOST ABCDEF12 +7" (28)
    // + " | " (3) + "DATA BLOCK +1048576 DECLUTTERED" (31, at most one block per target) = 92
    // characters; the row holds 96, so its padded right edge is at most 6 + 96 * 8 + 4 = 778, the
    // profile's minimum width. A 97th character is refused. The row is 14 pixels below the
    // data-block row (anchors 228 and 242): that row's padded bottom and this row's padded top are
    // both 240, so the two do not overlap.
    // REQ: OA-DSP-096
    #[test]
    fn the_track_loss_row_holds_the_longest_session_notices_below_the_data_block_row() {
        let plan = regional_status_plan().unwrap();
        let row = plan.row(StatusStripRow::TrackLoss).unwrap();
        let declutter = declutter_notice_text(crate::core::traffic::MAX_TARGETS).unwrap();
        assert_eq!(text_str(&declutter), "DATA BLOCK +1048576 DECLUTTERED");
        let longest = format!(
            "TRACKS NOT SHOWN 4294967295 | ALERT TRACK LOST ABCDEF12 +7 | {}",
            text_str(&declutter)
        );
        assert_eq!(longest.len(), 92);
        assert_eq!(row.bounds_for(&longest).unwrap().x1, 6 + 92 * 8 + 4);
        assert_eq!(row.bounds_for(&"W".repeat(96)).unwrap().x1, 778);
        assert!(row.bounds_for(&"W".repeat(97)).is_err());
        assert_eq!(row.max_chars(), 96);
        assert_eq!(row.colour(), palette::ALERT);
        let above = plan.row(StatusStripRow::DataBlockOmitted).unwrap();
        assert_eq!(above.reserved_bounds().y1, 240);
        assert_eq!(row.reserved_bounds().y0, 240);
        assert_eq!(above.max_chars(), 64);
    }

    // Derivation: the probe notice sits in the mode row to the right of the longest mode label
    // ("MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF", 54 characters, padded right edge
    // 8 + 2 + 54 * 7 = 388, as the mode row's glyphs are 7 pixels wide). The notice starts at 448
    // and holds 41 characters at the same size, so its padded right edge is 448 + 2 + 41 * 7 = 737,
    // inside the profile's 778-pixel minimum width.
    // The longest text, both parts, is 31 characters.
    // REQ: OA-REG-060
    #[test]
    fn the_probe_notice_fits_right_of_the_longest_mode_label_within_778_pixels() {
        let plan = regional_status_plan().unwrap();
        let notice = plan.row(StatusStripRow::ProbeNotice).unwrap();
        let mode = plan.row(StatusStripRow::Mode).unwrap();
        assert_eq!((notice.y_px(), notice.size()), (mode.y_px(), mode.size()));
        assert_eq!(notice.colour(), palette::ALERT);
        assert_eq!(notice.max_chars(), 41);
        assert_eq!(notice.bounds_for(&"W".repeat(41)).unwrap().x1, 737);
        assert!(notice.bounds_for(&"W".repeat(42)).is_err());
        let longest = probe_notice_text(true, true).unwrap();
        assert_eq!(longest, "PROBE DEGRADED | SUA NOT LOADED");
        assert_eq!(longest.len(), 31);
        let right = notice.bounds_for(longest).unwrap();
        assert!(right.x1 <= 737);
        let labels = [
            RegionalOperatorMode::FlightDataOnly,
            RegionalOperatorMode::Surveillance,
            RegionalOperatorMode::SurveillanceLost,
        ];
        let widest = labels
            .iter()
            .map(|m| {
                mode.bounds_for(regional_operator_mode_label(*m))
                    .unwrap()
                    .x1
            })
            .max()
            .unwrap();
        assert_eq!(widest, 8 + 2 + 54 * 7);
        assert!(widest < right.x0, "{widest} {}", right.x0);
        // The profile width the strip needs does not grow.
        let needed = regional_strip_requirements(RegionalStripProfile {
            max_data_blocks: 1,
            msaw_marker_budget: None,
        })
        .unwrap();
        assert!(
            needed.minimum_width_px() <= 778,
            "{}",
            needed.minimum_width_px()
        );
    }

    // Mutation: each state reads as its own words; neither is dropped when both hold.
    // REQ: OA-REG-060
    #[test]
    fn the_probe_notice_names_each_state_and_is_absent_when_neither_holds() {
        assert_eq!(probe_notice_text(false, false), None);
        assert_eq!(probe_notice_text(true, false), Some("PROBE DEGRADED"));
        assert_eq!(probe_notice_text(false, true), Some("SUA NOT LOADED"));
        assert_eq!(
            probe_notice_text(true, true),
            Some("PROBE DEGRADED | SUA NOT LOADED")
        );
    }

    // Mutation: swapping the two words, or dropping the count, changes what the controller reads
    // about blocks that were left off or shortened. Each count is its own notice.
    // REQ: OA-REG-020
    #[test]
    fn data_block_notice_names_each_count_that_is_above_zero() {
        let not_placed = |n| text_str(&data_block_notice_text(n).unwrap()).to_string();
        let decluttered = |n| text_str(&declutter_notice_text(n).unwrap()).to_string();
        assert_eq!(not_placed(3), "DATA BLOCK +3 NOT PLACED");
        assert_eq!(decluttered(5), "DATA BLOCK +5 DECLUTTERED");
        assert_eq!(not_placed(4096), "DATA BLOCK +4096 NOT PLACED");
        assert_eq!(decluttered(4096), "DATA BLOCK +4096 DECLUTTERED");
    }

    // Mutation: moving rows or corrupting their public style/bounds getters must fail the geometry oracle.
    // REQ: OA-REG-020
    #[test]
    fn reserved_rows_have_independent_numeric_bounds_and_derived_inset() {
        let plan = regional_status_plan().expect("status plan is valid");
        let rows: [(StatusStripRow, i32, u8, u32, usize, u8); 11] = [
            (StatusStripRow::Mode, 106, 7, 14, 64, palette::TEXT),
            (
                StatusStripRow::MsawHeading,
                124,
                10,
                14,
                128,
                palette::ALERT,
            ),
            (
                StatusStripRow::FinalHeading,
                142,
                10,
                14,
                128,
                palette::ALERT,
            ),
            (StatusStripRow::Safety(0), 160, 8, 12, 128, palette::ALERT),
            (StatusStripRow::Safety(1), 176, 8, 12, 128, palette::ALERT),
            (
                StatusStripRow::MsawOverflow,
                192,
                10,
                14,
                67,
                palette::ALERT,
            ),
            (
                StatusStripRow::FinalOverflow,
                210,
                10,
                14,
                67,
                palette::ALERT,
            ),
            (
                StatusStripRow::DataBlockOmitted,
                228,
                8,
                10,
                64,
                palette::ALERT,
            ),
            (StatusStripRow::TrackLoss, 242, 8, 10, 96, palette::ALERT),
            (StatusStripRow::Console(0), 256, 7, 9, 64, palette::TEXT),
            (StatusStripRow::Console(1), 269, 7, 9, 64, palette::TEXT),
        ];
        let mut bottoms = 0i32;
        for (index, (row_kind, anchor, size, pitch, chars, colour)) in rows.iter().enumerate() {
            let row = plan.row(*row_kind).expect("reserved row exists");
            assert_eq!(row.x_px(), 8);
            assert_eq!(row.y_px(), *anchor);
            assert_eq!(row.size(), *size);
            assert_eq!(row.pitch_px(), *pitch);
            assert_eq!(row.max_chars(), *chars);
            assert_eq!(row.colour(), *colour);
            assert_eq!(row.layer(), 15);
            let width_px = i32::try_from(
                (*chars)
                    .checked_mul(usize::from(*size))
                    .expect("bounded ASCII cell width"),
            )
            .expect("bounded ASCII cell width")
                + 4;
            let expected = TextBounds {
                x0: 6,
                y0: *anchor - 2,
                x1: 6 + width_px,
                y1: *anchor
                    + i32::try_from((*pitch).max((u32::from(*size) * 7 / 6) + 1))
                        .expect("bounded row pitch")
                    + 2,
            };
            assert_eq!(row.reserved_bounds(), expected);
            assert_eq!(
                row.bounds_for(&"A".repeat(*chars))
                    .expect("reserved text fits"),
                expected
            );
            assert!(row.bounds_for(&"A".repeat(chars + 1)).is_err());
            assert!(row.bounds_for("é").is_err());
            bottoms = bottoms.max(expected.y1);
            for (prior_kind, ..) in rows.iter().take(index) {
                let previous = plan.row(*prior_kind).expect("prior row exists");
                assert!(previous.reserved_bounds().y1 <= expected.y0);
            }
        }
        let heading = plan.row(StatusStripRow::MsawHeading).unwrap();
        assert!(heading.bounds_for(&"A".repeat(129)).is_err());
        assert!(heading.bounds_for("é").is_err());
        assert!(plan.row(StatusStripRow::Safety(2)).is_none());
        assert!(plan.row(StatusStripRow::Console(2)).is_none());
        assert_eq!(
            plan.top_inset_px(),
            u32::try_from(bottoms).expect("positive inset")
        );
    }

    // Mutation: clipping the maximum operator console row must fail the independently derived width.
    // REQ: OA-REG-020
    #[test]
    fn operator_width_uses_actual_mode_and_console_row_metrics() {
        let plan = regional_status_plan().expect("status plan is valid");
        let mode = "M".repeat(64);
        let console = "C".repeat(128);
        let minimum = plan
            .minimum_width_for_operator_rows(&mode, &console)
            .expect("maximum admitted operator rows fit a finite width");
        let rows = regional_operator_rows(&mode, &console).expect("maximum rows validate");
        // Font advance is 6/6 of size: 64*7px, x=8, 2px padding, 8px margin.
        let independently_derived_width = 8 + (64 * (7 * 6 / 6)) + 2 + 8;
        assert_eq!(minimum, independently_derived_width);
        assert_eq!(rows.console_count, 2);
    }

    // Mutation: weaken any byte, length, or indexed-row boundary and an invalid value is accepted.
    // REQ: OA-REG-020
    #[test]
    fn operator_rows_refuse_invalid_text_and_unknown_row_slots() {
        for mode in [
            "".to_owned(),
            "M".repeat(65),
            "é".into(),
            "\u{1f}".into(),
            "\u{7f}".into(),
        ] {
            assert!(regional_operator_rows(&mode, "").is_err());
        }
        for console in [
            "C".repeat(129),
            "é".into(),
            "\u{1f}".into(),
            "\u{7f}".into(),
        ] {
            assert!(regional_operator_rows("M", &console).is_err());
        }
        let plan = regional_status_plan().expect("valid renderer plan");
        assert!(plan.row(StatusStripRow::Safety(2)).is_none());
        assert!(plan.row(StatusStripRow::Console(2)).is_none());
    }

    // Mutation: replacing a mode label with a placeholder or corrupting its rendered rows must fail.
    // REQ: OA-REG-020
    #[test]
    fn operator_rows_render_the_exact_reserved_text_and_refuse_short_capacity_atomically() {
        use crate::core::list::{list_new, ListCaps};
        let plan = regional_status_plan().unwrap();
        let first = "A".repeat(64);
        let second = "B".repeat(64);
        let console = first.clone() + &second;
        let modes = [
            (
                RegionalOperatorMode::FlightDataOnly,
                "MODE FLIGHT DATA ONLY | FUSION OFF",
            ),
            (
                RegionalOperatorMode::Surveillance,
                "MODE SURVEILLANCE | FUSION OFF",
            ),
            (
                RegionalOperatorMode::SurveillanceLost,
                "MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF",
            ),
        ];
        for (mode, expected_mode) in modes {
            let mode = regional_operator_mode_label(mode);
            let caps = ListCaps {
                lines: 0,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 3,
                text_bytes: mode.len() + 128,
            };
            let mut list = list_new(caps).unwrap();
            append_regional_operator_rows(&mut list, &plan, mode, &console).unwrap();
            assert_eq!(list.texts.x, [128, 128, 128]);
            assert_eq!(list.texts.y, [1696, 4096, 4304]);
            assert_eq!(list.texts.size, [7, 7, 7]);
            assert_eq!(list.texts.align, [0, 0, 0]);
            for (row, expected) in [expected_mode, first.as_str(), second.as_str()]
                .iter()
                .enumerate()
            {
                let start = list.texts.start[row] as usize;
                let end = start + list.texts.len[row] as usize;
                assert_eq!(list.text.get(start..end), Some(*expected));
            }

            let mut short = list_new(ListCaps { texts: 2, ..caps }).unwrap();
            let before = short.clone();
            assert!(matches!(
                append_regional_operator_rows(&mut short, &plan, mode, &console),
                Err(DisplayError::Full { table: "texts", .. })
            ));
            assert_eq!(short, before);
        }
        let empty_console = regional_operator_rows("M", "").unwrap();
        assert_eq!(empty_console.console_count, 0);
    }
}
