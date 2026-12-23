//! The drawing's shared work (row w2-73, step 1b, OA-DIF-007): where a data block goes among the
//! others and the text on the map, the conflict connectors and their labels, the status band, the
//! base of the overlay the controls redraw cuts back to, and the notices a display writes of
//! what it could not place. Everything here is the display's: nothing names the engine. Class: shell.

use crate::block_grid::{
    BlockGrid, PlaceMask, BLOCK_KIND_LABEL, BLOCK_KIND_LEADER, BLOCK_KIND_PLACED,
    BLOCK_KIND_PRIORITY, BLOCK_KIND_SYMBOL,
};
use crate::stage_clock;
use oa_display::core::font::{self, TextBounds};
use oa_display::core::list::DisplayList;
use oa_display::core::profile::TextSizes;
use oa_display::core::project::{project, Projection};
use oa_display::core::safety::SafetyStats;
use oa_display::core::scene::{LAYER_ARTCC_HIGH, LAYER_TEXT, LEGEND_STRIP_PX};
use oa_display::core::traffic::{
    block_alert, block_span, is_tag_line, policy_flags, BlockSpans, LAYER_BLOCK, LAYER_EMERGENCY,
    MAX_BLOCK_LINES, MORE_MARK,
};
use std::collections::BTreeMap;

pub const CA_CONNECTOR_LAYER: u8 = 12;

pub const CA_LABEL_LAYER: u8 = 15;

/// A doubted pair's connector is drawn as this many dashes (lines, 2 px wide) from one aircraft
/// to the other; an undoubted pair's is one line.
pub const CA_DASHES_PER_CONNECTOR: usize = 16;

/// At most this many connectors of one frame are dashed, so the line reservation stays bounded
/// whatever the open-alert limit; a doubted pair past it is drawn solid and its list row still
/// ends in `?`.
pub const CA_DASHED_CONNECTORS: usize = 64;

/// Rows of the CA list below its heading. More active pairs than this are counted in the heading
/// (`CA n (+k NOT LISTED)`), problem pairs first so a pair that cannot be drawn is never the one
/// left off.
pub const CA_LIST_ROWS: usize = oa_display::core::alert_list::ROWS;

pub const CA_LIST_MARGIN_PX: i32 = oa_display::core::alert_list::MARGIN_PX;

/// Rows of the MSAW list below its heading `LA <n>`, with the same overflow rule as the CA list.
pub const MSAW_LIST_ROWS: usize = oa_display::core::alert_list::ROWS;

/// The first report of an aircraft the tracker has not yet confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstReport {
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub source_ns: i64,
}

/// Half-size of the plus of a first-report symbol, pixels.
pub const FIRST_REPORT_HALF_PX: i32 = 4;

pub const FIRST_REPORT_LAYER: u8 = oa_display::core::traffic::LAYER_SYMBOL;

/// Draws each held first report as a plain plus in the dim colour, with no data block: a form
/// no confirmed track uses (those are squares and diamonds), so colour is not the only code.
/// It adds only display primitives; the display set, tracker and alert nets are untouched.
pub fn append_first_reports(
    list: &mut DisplayList,
    projection: &Projection,
    reports: &BTreeMap<u32, FirstReport>,
) -> Result<u32, String> {
    append_first_reports_at(
        list,
        projection,
        reports
            .values()
            .map(|report| (report.lat_e7, report.lon_e7)),
    )
}

/// [`append_first_reports`] for the positions (latitude and longitude, 1e-7 degree) of the reports.
pub fn append_first_reports_at(
    list: &mut DisplayList,
    projection: &Projection,
    reports: impl Iterator<Item = (i32, i32)>,
) -> Result<u32, String> {
    let rect = scope_rect(projection).ok_or("invalid scope bounds for first reports")?;
    let half = FIRST_REPORT_HALF_PX * 16;
    let mut shown = 0u32;
    for (lat_e7, lon_e7) in reports {
        let Some((x, y)) = project(projection, lat_e7, lon_e7) else {
            continue;
        };
        if !on_scope(rect, (x, y)) {
            continue;
        }
        let ink = oa_display::core::palette::DIM_TEXT;
        oa_display::core::list::push_line(
            list,
            (x - half, y),
            (x + half, y),
            ink,
            FIRST_REPORT_LAYER,
        )
        .map_err(err)?;
        oa_display::core::list::push_line(
            list,
            (x, y - half),
            (x, y + half),
            ink,
            FIRST_REPORT_LAYER,
        )
        .map_err(err)?;
        shown = shown.saturating_add(1);
    }
    Ok(shown)
}

// A7.2: cold lengths in the current owned display list, never exported across a module.
#[derive(Clone, Copy)]
pub struct OverlayBase {
    pub lines: usize,
    pub rects: usize,
    pub circles: usize,
    pub polylines: usize,
    pub poly_vertices: usize,
    pub texts: usize,
    pub bytes: usize,
    pub layers: u16,
}

/// OA-CA-035 display accounting. No urgency tier is inferred from prediction values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaOverlayStats {
    pub pairs_examined: u32,
    pub pairs_drawn: u32,
    pub pairs_offscreen: u32,
    pub pairs_unlocated: u32,
}

pub fn err(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

/// The strip plan for rows drawn at `sizes`; today's plan at today's sizes.
pub fn regional_status_plan_for(
    sizes: &TextSizes,
) -> Result<oa_display::core::status_strip::RegionalStatusPlan, String> {
    oa_display::core::status_strip::regional_status_plan_with(sizes).map_err(err)
}

/// Where the coast list and the status area stand when they are drawn, and what they need of the
/// frame. The coast list stands below the MSAW list's reserved area and the status area below the
/// CA list's, each from that list's own maximum rows and not its current ones, so nothing moves
/// when an alert appears. The alert lists never move or shrink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FurnitureLayout {
    /// Top of the coast list's first row, pixels from the top of the frame.
    pub coast_top_px: i32,
    /// Top of the status area's first row.
    pub status_top_px: i32,
    /// Bottom of each at its maximum rows.
    pub coast_bottom_px: i32,
    pub status_bottom_px: i32,
    /// Characters of the widest coast list row and of the widest status area row.
    pub coast_chars: usize,
    /// Text size and row pitch of the coast list, pixels.
    pub coast_size: u8,
    pub status_chars: usize,
    /// Height of the `SURVEILLANCE LOST` word with its step line under it, pixels.
    pub lost_unit_px: i32,
}

/// The first pixel row of the alert lists: the status plan's inset, or the scope's own inset when
/// that is smaller. With the band reserved the lists stand in it.
pub fn alert_list_band_top(
    proj: &oa_display::core::project::Projection,
    sizes: &TextSizes,
) -> Result<i32, String> {
    let status = regional_status_plan_for(sizes)?.top_inset_px();
    i32::try_from(proj.top_inset.min(status)).map_err(|_| "scope inset".to_owned())
}

/// The row pitch of the alert lists at text size `size`: 16 px at 10, growing with the size.
pub fn alert_list_pitch(size: u8) -> Result<i32, String> {
    oa_display::core::alert_list::pitch_px(size)
        .and_then(|pitch| i32::try_from(pitch).ok())
        .ok_or_else(|| "alert list row pitch overflows".to_owned())
}

/// The padded bounds, left and right, of one text row at `size` of `chars` characters.
/// The line pitch has no part in them for one row, so it is the size alone.
pub fn furniture_span_px(x_px: i32, size: u8, align: u8, chars: usize) -> (i32, i32) {
    let b = oa_display::core::font::text_block_bounds_px(
        (x_px.saturating_mul(16), 0),
        size,
        align,
        chars,
        1,
        u32::from(size),
    );
    (b.x0, b.x1)
}

/// Whether a frame `width` wide has the coast list (at the left) and the status area (at the right)
/// clear of each other, and the `SURVEILLANCE LOST` notice centred clear of the coast list, by the
/// padded bounds the rendered rows are checked with. The status area's rows are 36 characters wide
/// and reach in under the centred notice on a narrow frame; the notice is not refused for that, it
/// is placed below those rows by their ink (`append_lost_notice`), and `furniture_min_height_px`
/// keeps room for it there.
pub fn furniture_width_clear(layout: FurnitureLayout, width: i32) -> bool {
    use oa_display::core::list::{ALIGN_CENTRE, ALIGN_LEFT, ALIGN_RIGHT};
    let coast = furniture_span_px(
        oa_display::core::coast_list::COAST_LIST_LEFT_PX,
        layout.coast_size,
        ALIGN_LEFT,
        layout.coast_chars,
    );
    let status = furniture_span_px(
        width - oa_display::core::status_area::STATUS_AREA_RIGHT_PX,
        oa_display::core::status_area::STATUS_AREA_SIZE,
        ALIGN_RIGHT,
        layout.status_chars,
    );
    let notice = furniture_span_px(
        width / 2,
        oa_display::core::safety::SURVEILLANCE_LOST_SIZE,
        ALIGN_CENTRE,
        oa_display::core::safety::SURVEILLANCE_LOST_TEXT.len(),
    );
    coast.1 <= notice.0 && coast.1 <= status.0
}

/// The least frame width at which the furniture stands clear (see `furniture_width_clear`). A
/// width is clear from some width on, so the first clear width is the least.
pub fn furniture_min_width_px(layout: FurnitureLayout) -> i32 {
    (0..=MAX_FURNITURE_WIDTH_PX)
        .find(|&w| furniture_width_clear(layout, w))
        .unwrap_or(i32::MAX)
}

/// The widest frame the furniture is sized against; a wider one only has more room.
pub const MAX_FURNITURE_WIDTH_PX: i32 = 8_192;

/// The least frame height that holds the furniture above the footer line: the stamp's padded
/// bounds start 2 px above its anchor. The `SURVEILLANCE LOST` word and its step line, as one unit,
/// must also have a place below the status rows, when they cannot stand clear of them at the
/// centre: the unit's padded bounds begin 2 px below the last row's padded end and run the word's
/// size, the gap, the step line's size and 2 px more.
pub fn furniture_min_height_px(layout: FurnitureLayout) -> i32 {
    let footer = layout.coast_bottom_px.max(layout.status_bottom_px)
        + oa_scope_core::frame::STAMP_FROM_BOTTOM_PX
        + 2;
    let notice = layout.status_bottom_px + 2 + 2 + layout.lost_unit_px + 2;
    footer.max(notice)
}

/// Refuses a frame that cannot hold the furniture clear of the alert lists, the notice, the strip
/// and the footer, naming what does not fit, the pixels it needs and the pixels the frame gives.
pub fn furniture_fits(
    layout: FurnitureLayout,
    tracks: usize,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let most = oa_display::core::status_area::STATUS_AREA_MAX_TRACKS;
    if tracks > most {
        return Err(format!(
            "the coast list and status area do not fit {tracks} tracks: their rows are sized for {most}"
        ));
    }
    let need_width = furniture_min_width_px(layout);
    if i64::from(width) < i64::from(need_width) {
        return Err(format!(
            "the coast list and status area do not fit the frame width: they need {need_width} px to stand clear of each other and of the SURVEILLANCE LOST notice, the frame gives {width} px"
        ));
    }
    let need_height = furniture_min_height_px(layout);
    if i64::from(height) < i64::from(need_height) {
        return Err(format!(
            "the coast list and status area do not fit the frame height: they need {need_height} px to stand below the alert lists and above the footer, the frame gives {height} px"
        ));
    }
    Ok(())
}

pub fn orientation(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> i8 {
    let ab_x = i128::from(b.0) - i128::from(a.0);
    let ab_y = i128::from(b.1) - i128::from(a.1);
    let ac_x = i128::from(c.0) - i128::from(a.0);
    let ac_y = i128::from(c.1) - i128::from(a.1);
    match ab_x * ac_y - ab_y * ac_x {
        cross if cross < 0 => -1,
        cross if cross > 0 => 1,
        _ => 0,
    }
}

pub fn on_segment(a: (i32, i32), b: (i32, i32), p: (i32, i32)) -> bool {
    between(p.0, a.0, b.0) && between(p.1, a.1, b.1)
}

pub fn segments_intersect(a: (i32, i32), b: (i32, i32), c: (i32, i32), d: (i32, i32)) -> bool {
    let (ab_c, ab_d, cd_a, cd_b) = (
        orientation(a, b, c),
        orientation(a, b, d),
        orientation(c, d, a),
        orientation(c, d, b),
    );
    (ab_c == 0 && on_segment(a, b, c))
        || (ab_d == 0 && on_segment(a, b, d))
        || (cd_a == 0 && on_segment(c, d, a))
        || (cd_b == 0 && on_segment(c, d, b))
        || (ab_c != ab_d && cd_a != cd_b)
}

pub fn scope_rect(
    projection: &oa_display::core::project::Projection,
) -> Option<(i32, i32, i32, i32)> {
    let right = i64::from(projection.width)
        .checked_mul(16)?
        .checked_sub(1)?;
    let top = i64::from(projection.top_inset).checked_mul(16)?;
    let bottom = i64::from(projection.height)
        .checked_mul(16)?
        .checked_sub(1)?;
    let (right, top, bottom) = (
        i32::try_from(right).ok()?,
        i32::try_from(top).ok()?,
        i32::try_from(bottom).ok()?,
    );
    (top <= bottom).then_some((0, top, right, bottom))
}

/// Whether the point is on the scope, its edges included. `rect` is [`scope_rect`]'s.
pub fn on_scope((left, top, right, bottom): (i32, i32, i32, i32), (x, y): (i32, i32)) -> bool {
    (left..=right).contains(&x) && (top..=bottom).contains(&y)
}

pub fn segment_intersects_rect(a: (i32, i32), b: (i32, i32), rect: (i32, i32, i32, i32)) -> bool {
    let (left, top, right, bottom) = rect;
    let inside =
        |point: (i32, i32)| (left..=right).contains(&point.0) && (top..=bottom).contains(&point.1);
    if inside(a) || inside(b) {
        return true;
    }
    let top_left = (left, top);
    let top_right = (right, top);
    let bottom_left = (left, bottom);
    let bottom_right = (right, bottom);
    [
        (top_left, top_right),
        (top_right, bottom_right),
        (bottom_right, bottom_left),
        (bottom_left, top_left),
    ]
    .iter()
    .any(|(edge_a, edge_b)| segments_intersect(a, b, *edge_a, *edge_b))
}

pub fn increment_ca_overlay(count: &mut u32) -> Result<(), String> {
    *count = count
        .checked_add(1)
        .ok_or_else(|| "CA overlay counter overflow".to_owned())?;
    Ok(())
}

/// What became of one active CA pair on the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaPairState {
    /// Connector and label drawn.
    Drawn,
    /// Both aircraft are located but the connector misses the scope.
    OffMap,
    /// An aircraft has no current position on the scope.
    NoPosition,
    /// Hidden by an explicit suppression or inhibition.
    Suppressed,
}

/// The segment `a` to `b` cut where it crosses the pixel row `floor` (in sixteenths), keeping the
/// part at or under it. A segment wholly under it, or wholly above it, is returned as it is.
pub fn clip_below(a: (i32, i32), b: (i32, i32), floor: i32) -> ((i32, i32), (i32, i32)) {
    let cut = |inside: (i32, i32), outside: (i32, i32)| {
        let (dy_all, dy_in) = (
            i64::from(outside.1) - i64::from(inside.1),
            i64::from(floor) - i64::from(inside.1),
        );
        if dy_all == 0 {
            return outside;
        }
        let x = i64::from(inside.0) + (i64::from(outside.0) - i64::from(inside.0)) * dy_in / dy_all;
        (x as i32, floor)
    };
    match (a.1 < floor, b.1 < floor) {
        (true, false) => (cut(b, a), b),
        (false, true) => (a, cut(a, b)),
        _ => (a, b),
    }
}

/// One conflict connector from `a` to `b`: a solid line, or when `doubt` is set 16 dashes that
/// start on `a` and end on `b`, so both look alike from end to end.
pub fn push_ca_connector(
    list: &mut oa_display::core::list::DisplayList,
    a: (i32, i32),
    b: (i32, i32),
    doubt: bool,
) -> Result<(), String> {
    let push = |list: &mut oa_display::core::list::DisplayList, from, to| {
        oa_display::core::list::push_line_w(
            list,
            from,
            to,
            oa_display::core::palette::ALERT,
            CA_CONNECTOR_LAYER,
            2,
        )
        .map_err(err)
    };
    if !doubt {
        return push(list, a, b);
    }
    // 31 equal parts, the even ones drawn: dash `i` runs from part `2i` to part `2i + 1`.
    let parts = i64::try_from(2 * CA_DASHES_PER_CONNECTOR - 1).map_err(|_| "dash count")?;
    let along = |part: i64| {
        let at = |from: i32, to: i32| {
            (i64::from(from) + (i64::from(to) - i64::from(from)) * part / parts) as i32
        };
        (at(a.0, b.0), at(a.1, b.1))
    };
    for dash in 0..CA_DASHES_PER_CONNECTOR {
        let part = i64::try_from(dash * 2).map_err(|_| "dash index")?;
        push(list, along(part), along(part + 1))?;
    }
    Ok(())
}

/// What the connector and the label of one conflict pair are drawn from.
// A7.2: cold struct, size guard waived (one per open pair).
#[derive(Clone, Copy, Debug)]
pub struct CaPairDraw {
    pub addr_a: u32,
    pub addr_b: u32,
    pub doubt: bool,
    /// The tag drawn at the connector: `CA`, `CA!` or `CA!!`.
    pub tag: &'static str,
}

/// The connectors and labels of `pairs`, in the order given: where each pair is drawn, or why it is
/// not (`states` gets one entry for each). `locate` gives the scope position (1/16 pixel) of an
/// aircraft, or none when it has no position on the scope.
pub fn render_ca_pairs(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    pairs: impl ExactSizeIterator<Item = CaPairDraw>,
    locate: impl Fn(u32) -> Option<(i32, i32)>,
    states: &mut Vec<CaPairState>,
    sizes: &TextSizes,
) -> Result<CaOverlayStats, String> {
    let mut stats = CaOverlayStats {
        pairs_examined: u32::try_from(pairs.len()).map_err(|_| "CA alert count overflow")?,
        ..CaOverlayStats::default()
    };
    if pairs.len() == 0 {
        return Ok(stats);
    }
    let rect = scope_rect(projection).ok_or("invalid scope bounds for CA overlay")?;
    let mut dashed_connectors = 0usize;
    for pair in pairs {
        let (Some(point_a), Some(point_b)) = (locate(pair.addr_a), locate(pair.addr_b)) else {
            increment_ca_overlay(&mut stats.pairs_unlocated)?;
            states.push(CaPairState::NoPosition);
            continue;
        };
        if !segment_intersects_rect(point_a, point_b, rect) {
            increment_ca_overlay(&mut stats.pairs_offscreen)?;
            states.push(CaPairState::OffMap);
            continue;
        }
        let dashed = pair.doubt && dashed_connectors < CA_DASHED_CONNECTORS;
        if dashed {
            dashed_connectors += 1;
        }
        // With the alert lists in their band, a connector never reaches up into it.
        let in_band = regional_status_plan_for(sizes)
            .is_ok_and(|plan| projection.top_inset > plan.top_inset_px());
        let (from, to) = if in_band {
            clip_below(point_a, point_b, rect.1)
        } else {
            (point_a, point_b)
        };
        push_ca_connector(list, from, to, dashed)?;
        let mid_x = ((i64::from(point_a.0) + i64::from(point_b.0)) / 2) as i32;
        let mid_y = ((i64::from(point_a.1) + i64::from(point_b.1)) / 2) as i32;
        let label_x = mid_x.clamp(rect.0, rect.2);
        let label_y = mid_y
            .saturating_sub(i32::from(sizes.pair_label / 2) * 16)
            .clamp(rect.1, rect.3);
        oa_display::core::list::push_text(
            list,
            (label_x, label_y),
            sizes.pair_label,
            oa_display::core::list::ALIGN_CENTRE,
            oa_display::core::palette::ALERT,
            CA_LABEL_LAYER,
            pair.tag,
        )
        .map_err(err)?;
        increment_ca_overlay(&mut stats.pairs_drawn)?;
        states.push(CaPairState::Drawn);
    }
    let classified = stats
        .pairs_drawn
        .checked_add(stats.pairs_offscreen)
        .and_then(|count| count.checked_add(stats.pairs_unlocated))
        .ok_or("CA overlay classification overflow")?;
    if classified != stats.pairs_examined {
        return Err("CA overlay classification is incomplete".into());
    }
    Ok(stats)
}

/// The safety accounting of a built frame, or the reason the frame cannot be shown: nothing
/// refused, malformed, clipped or unrepresentable, and no target under the banner.
pub fn checked_scope_info(
    info: &oa_scope_core::frame::FrameInfo,
    raw_picture: bool,
) -> Result<SafetyStats, String> {
    let safety_stats = info
        .safety_stats
        .ok_or("regional scope omitted safety-layer accounting")?;
    if safety_stats.targets_under_banner != 0 {
        return Err("regional safety banner overlaps a displayed target".into());
    }
    // The raw picture's full table is counted into its notice; a frame of tracks that lost a target
    // for room is refused.
    if (info.refused != 0 && !raw_picture)
        || info.malformed != 0
        || info.stamp_clipped
        || info.ownership_clipped
        || info.convert.invalid_position != 0
        || info.convert.unprojectable != 0
        || info.convert.columns_inconsistent != 0
    {
        return Err("scope lost or could not represent current evidence".into());
    }
    Ok(safety_stats)
}

/// The opaque band under the legend strip the status lines stand on, and the rule under it.
pub fn push_status_band_into(
    list: &mut DisplayList,
    proj: &Projection,
    sizes: &TextSizes,
) -> Result<(), String> {
    let inset = regional_status_plan_for(sizes)?.top_inset_px();
    let inset_i32 = i32::try_from(inset).map_err(|_| "status strip inset")?;
    oa_display::list::push_rect(
        list,
        (
            0,
            i32::try_from(LEGEND_STRIP_PX).map_err(|_| "legend strip height")? * 16,
        ),
        (
            i32::try_from(proj.width).map_err(|_| "panel width")? * 16,
            inset_i32 * 16,
        ),
        oa_display::palette::BACKGROUND,
        14,
    )
    .map_err(err)?;
    oa_display::list::push_line(
        list,
        (0, inset_i32.saturating_sub(1) * 16),
        (
            i32::try_from(proj.width).map_err(|_| "panel width")? * 16,
            inset_i32.saturating_sub(1) * 16,
        ),
        oa_display::palette::DIM_TEXT,
        15,
    )
    .map_err(err)
}

// What the presentation frame reads of the surveillance: the same tables and the same functions
// the scope is drawn from, read after the frame is made (`crate::presentation`).

/// The identity a ghost shows: line 1 of its aircraft's data block, from the same displayed
/// target (callsign, and the callsign-conflict flag), so a callsign in doubt shows as the hex
/// address. An aircraft with no displayed target shows its hex address, never a callsign.
pub fn ghost_identity(
    targets: &oa_display::core::traffic::TargetColumns<'_>,
    address: u32,
) -> oa_display::core::text::TextBuf {
    let (callsign, conflict) = targets
        .addr
        .iter()
        .position(|a| *a == address)
        .and_then(|i| Some((*targets.callsign.get(i)?, *targets.flags.get(i)?)))
        .map_or(([0; 8], false), |(callsign, flags)| {
            (
                callsign,
                flags & oa_display::core::traffic::T_CS_CONFLICT != 0,
            )
        });
    let mut label = oa_display::core::text::text_new();
    oa_display::core::traffic::ident_text(&mut label, &callsign, address, conflict);
    label
}

// A3 exception: these per-target identity, text-span, center, and measured-box fields are read
// together in each bounded placement pass; the cache is cleared at every new scan.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct BlockGroup {
    pub address: u32,
    pub start: u32,
    pub end: u32,
    pub center: (i32, i32),
    pub original: TextBounds,
    pub original_lengths: [u8; MAX_BLOCK_LINES],
    /// 0, or one more than the number of placed blocks (of the pass that set it) that, with the
    /// symbols and the view, took every candidate place of the block ([`every_place_is_taken`]);
    /// only trusted while the symbols and the view are those it was worked out against and those
    /// placed blocks are still placed. The two top bits, [`ALERTED`] and [`EDITED`], are not part of
    /// the count.
    pub taken_by: u16,
}

/// The bit of [`BlockGroup::taken_by`] that says the target holds an alert ([`block_alerted`]); the
/// count of placed blocks is far under it and [`EDITED`]. Kept there so a group stays 44 bytes.
const ALERTED: u16 = 1 << 15;
/// The bit that says the last pass drew a row of the block at another height or with another text
/// than the build gave it ([`apply_reduced`]), which the next pass puts back
/// ([`restore_edited_rows`]).
const EDITED: u16 = 1 << 14;
/// The bits of [`BlockGroup::taken_by`] that are the count.
const TAKEN_COUNT: u16 = EDITED - 1;

/// What one declutter pass did to the blocks: blocks left off the scope, blocks placed shortened,
/// and the symbols (1/16 pixel) of the unplaced blocks that held a tag, which get the dashed mark
/// of [`append_unplaced_marks`] once the last pass of the frame is done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockCounts {
    pub not_placed: usize,
    pub decluttered: usize,
    pub unplaced_marks: Vec<(i32, i32)>,
}

/// Starts a pass's counts from nothing, in the buffer the last frame's marks were kept in.
pub fn begin_counts(counts: &mut BlockCounts, grid: &mut BlockGrid) {
    // A pass after the first of a frame has the buffer the last one grew in `counts`; the larger
    // of that and the spare is kept, so no pass starts from an empty one.
    let mut marks = std::mem::take(&mut grid.spare_marks);
    let grown = std::mem::take(&mut counts.unplaced_marks);
    if grown.capacity() > marks.capacity() {
        marks = grown;
    }
    marks.clear();
    *counts = BlockCounts {
        unplaced_marks: marks,
        ..BlockCounts::default()
    };
}

/// Keeps the pass's marks buffer, emptied of its use, for the next frame's pass.
pub fn keep_marks(counts: &mut BlockCounts, grid: &mut BlockGrid) {
    grid.spare_marks = std::mem::take(&mut counts.unplaced_marks);
}

/// Draws the dashed outline of every symbol whose block could not be placed and held a doubt tag
/// (`oa_display::core::traffic::push_unplaced_mark`). Called after the last placement pass of a
/// frame, because it adds lines and a later pass would not remove them.
pub fn append_unplaced_marks(list: &mut DisplayList, counts: &BlockCounts) -> Result<(), String> {
    for &center in &counts.unplaced_marks {
        oa_display::core::traffic::push_unplaced_mark(list, center).map_err(err)?;
    }
    Ok(())
}

/// The addresses whose policy is symbol-only, or whose block the controller suspended, and that have no tag to show: the targets drawn with
/// no block at all. A symbol-only target with a doubt tag has a one-line block like any other.
pub fn blockless_targets(
    displayed: &oa_display::core::traffic::TargetColumns<'_>,
    policies: Option<&[oa_display::core::traffic::TrafficBlockPolicy]>,
) -> Vec<u32> {
    let mut out: Vec<u32> = displayed
        .addr
        .iter()
        .zip(displayed.flags)
        .filter_map(|(&address, &flags)| {
            let policy = policies?
                .binary_search_by_key(&address, |policy| policy.address)
                .ok()
                .and_then(|index| policies?.get(index))?;
            ((policy.detail == oa_display::core::traffic::TrafficBlockDetail::SymbolOnly
                || policy.identity_claims & oa_display::core::traffic::MARK_BLOCK_SUSPENDED != 0)
                && !oa_display::core::traffic::doubt_or_claim_present(
                    policy_flags(flags, policy),
                    policy.identity_claims,
                ))
            .then_some(address)
        })
        .collect();
    out.sort_unstable();
    out
}

pub fn block_group_text_span(group: &BlockGroup) -> Result<(usize, usize), String> {
    Ok((
        usize::try_from(group.start).map_err(|_| "traffic block start is unrepresentable")?,
        usize::try_from(group.end).map_err(|_| "traffic block end is unrepresentable")?,
    ))
}

pub fn text_at(list: &DisplayList, row: usize) -> &str {
    list.texts
        .start
        .get(row)
        .zip(list.texts.len.get(row))
        .and_then(|(&start, &len)| {
            let begin = usize::try_from(start).ok()?;
            let end = begin.checked_add(usize::try_from(len).ok()?)?;
            list.text.get(begin..end)
        })
        .unwrap_or("")
}

pub fn block_bounds(list: &DisplayList, start: usize, end: usize) -> Result<TextBounds, String> {
    let mut bounds: Option<TextBounds> = None;
    for row in start..end {
        let current = text_row_bounds(list, row)?;
        bounds = Some(match bounds {
            Some(previous) => TextBounds {
                x0: previous.x0.min(current.x0),
                y0: previous.y0.min(current.y0),
                x1: previous.x1.max(current.x1),
                y1: previous.y1.max(current.y1),
            },
            None => current,
        });
    }
    bounds.ok_or_else(|| "empty traffic text block".into())
}

pub fn overlap_area(a: TextBounds, b: TextBounds) -> i64 {
    i64::from((a.x1.min(b.x1) - a.x0.max(b.x0)).max(0))
        .saturating_mul(i64::from((a.y1.min(b.y1) - a.y0.max(b.y0)).max(0)))
}

pub fn symbol_bounds(center: (i32, i32)) -> TextBounds {
    let x = center.0 / 16;
    let y = center.1 / 16;
    TextBounds {
        x0: x - 9,
        y0: y - 9,
        x1: x + 10,
        y1: y + 10,
    }
}

/// The obstacles of the exhaustive placement, the reference the indexed one is tested against.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
#[repr(C)]
pub struct BlockPlacementObstacles<'a> {
    pub placed: &'a [TextBounds],
    pub priority: &'a [TextBounds],
}

/// What a candidate block position is tested against. Every method is a sum or an any over the
/// obstacles it names, so the order in which an implementation visits them cannot change a result.
pub trait BlockObstacles {
    /// Total overlap area with the warning text, which a block must never cover.
    fn priority_overlap(&self, candidate: TextBounds) -> i64;
    /// Total overlap area with the placed blocks and the symbols, and with the map labels when
    /// `with_map` is set.
    fn ordinary_overlap(&self, candidate: TextBounds, with_map: bool) -> i64;
    /// Whether warning text, a placed block or a symbol overlaps `bounds`.
    fn blocked(&self, bounds: TextBounds) -> bool;
    /// Whether a symbol or a placed block overlaps `bounds`: [`BlockObstacles::blocked`] but for
    /// the warning text.
    #[cfg(any(test, feature = "test-support"))]
    fn symbol_or_placed_blocks(&self, bounds: TextBounds) -> bool;
    /// Whether a symbol overlaps `bounds`.
    fn symbol_blocks(&self, bounds: TextBounds) -> bool;
    /// Whether a placed block overlaps `bounds`.
    fn placed_blocks(&self, bounds: TextBounds) -> bool;
    /// Whether warning text or a placed block overlaps `bounds`: [`BlockObstacles::blocked`]
    /// without the symbols.
    fn priority_or_placed_blocks(&self, bounds: TextBounds) -> bool;
    /// Whether the leader line of a block at `candidate` about the symbol at `center` (1/16 pixel)
    /// crosses what `level` names, or a placed leader line crosses the block.
    fn leader_crosses(&self, center: (i32, i32), candidate: TextBounds, level: LeaderLevel)
        -> bool;
    /// The place the block of `address` had last time, as `ring * 8 + direction`.
    fn previous_place(&self, _address: u32) -> Option<usize> {
        None
    }
}

/// What the leader line of a block is asked to keep clear of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeaderLevel {
    /// Every other block and every other leader line.
    Lines,
    /// Every other block.
    Blocks,
    /// Nothing: the leader line is not asked about.
    Off,
}

/// The obstacles as the exhaustive placement tests them: every one, in turn.
#[cfg(any(test, feature = "test-support"))]
pub struct BruteScene<'a> {
    pub obstacles: BlockPlacementObstacles<'a>,
    pub symbols: &'a [(i32, i32)],
    pub labels: &'a [(usize, TextBounds)],
}

#[cfg(any(test, feature = "test-support"))]
impl BlockObstacles for BruteScene<'_> {
    fn priority_overlap(&self, candidate: TextBounds) -> i64 {
        self.obstacles.priority.iter().fold(0i64, |sum, &bounds| {
            sum.saturating_add(overlap_area(candidate, bounds))
        })
    }

    fn ordinary_overlap(&self, candidate: TextBounds, with_map: bool) -> i64 {
        let labels: &[(usize, TextBounds)] = if with_map { self.labels } else { &[] };
        self.obstacles
            .placed
            .iter()
            .fold(0i64, |sum, &bounds| {
                sum.saturating_add(overlap_area(candidate, bounds))
            })
            .saturating_add(self.symbols.iter().fold(0i64, |sum, &at| {
                sum.saturating_add(overlap_area(candidate, symbol_bounds(at)))
            }))
            .saturating_add(labels.iter().fold(0i64, |sum, (_, bounds)| {
                sum.saturating_add(overlap_area(candidate, *bounds))
            }))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn symbol_or_placed_blocks(&self, bounds: TextBounds) -> bool {
        self.obstacles
            .placed
            .iter()
            .any(|obstacle| overlap_area(bounds, *obstacle) > 0)
            || self
                .symbols
                .iter()
                .any(|&center| overlap_area(bounds, symbol_bounds(center)) > 0)
    }

    fn symbol_blocks(&self, bounds: TextBounds) -> bool {
        self.symbols
            .iter()
            .any(|&center| overlap_area(bounds, symbol_bounds(center)) > 0)
    }

    fn placed_blocks(&self, bounds: TextBounds) -> bool {
        self.obstacles
            .placed
            .iter()
            .any(|obstacle| overlap_area(bounds, *obstacle) > 0)
    }

    fn priority_or_placed_blocks(&self, bounds: TextBounds) -> bool {
        self.obstacles
            .priority
            .iter()
            .chain(self.obstacles.placed)
            .any(|obstacle| overlap_area(bounds, *obstacle) > 0)
    }

    fn blocked(&self, bounds: TextBounds) -> bool {
        self.obstacles
            .priority
            .iter()
            .chain(self.obstacles.placed)
            .any(|obstacle| overlap_area(bounds, *obstacle) > 0)
            || self
                .symbols
                .iter()
                .any(|&center| overlap_area(bounds, symbol_bounds(center)) > 0)
    }

    fn leader_crosses(
        &self,
        center: (i32, i32),
        candidate: TextBounds,
        level: LeaderLevel,
    ) -> bool {
        level != LeaderLevel::Off && {
            let line = leader_line_of(center, candidate);
            self.obstacles
                .placed
                .iter()
                .any(|&b| line_crosses_block(line, b))
        }
    }
}

/// A leader line, from and to, 1/16 pixel.
pub type LeaderLine = ((i32, i32), (i32, i32));

/// The leader line from the symbol at `center` (1/16 pixel) to a block at `bounds`.
pub fn leader_line_of(center: (i32, i32), bounds: TextBounds) -> LeaderLine {
    oa_display::core::block_places::leader_line(
        center,
        [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
    )
}

/// The box (pixels) of a leader line (1/16 pixel), as a query of the grid.
pub fn line_query(line: LeaderLine) -> TextBounds {
    let [x0, y0, x1, y1] = oa_display::core::block_places::segment_bounds(line);
    TextBounds { x0, y0, x1, y1 }
}

/// The obstacles of one declutter pass, looked up through the grid: only those in the cells a
/// candidate covers are tested, and the sums are the same as the exhaustive ones.
pub struct GridScene<'a> {
    /// The questions asked of the scene, by kind: places tested for every place taken, places
    /// tested for a clear one, places scored. For the stage table only.
    pub probes: std::cell::Cell<[u32; 3]>,
    pub grid: &'a BlockGrid,
    pub priority: &'a [TextBounds],
    pub placed: &'a [TextBounds],
    /// The leader line of each placed block, by the same index (no length when it has none).
    pub leaders: &'a [LeaderLine],
    /// The place each block had last time, by address.
    pub places: &'a [(u32, u8)],
    pub symbols: &'a [TextBounds],
    pub labels: &'a [(usize, TextBounds)],
    #[cfg(any(test, feature = "test-support"))]
    pub centers: &'a [(i32, i32)],
}

impl GridScene<'_> {
    pub fn count_probe(&self, kind: usize) {
        let mut now = self.probes.get();
        if let Some(n) = now.get_mut(kind) {
            *n = n.wrapping_add(1);
        }
        self.probes.set(now);
    }
}

impl BlockObstacles for GridScene<'_> {
    fn priority_overlap(&self, candidate: TextBounds) -> i64 {
        self.grid
            .overlap_sum(BLOCK_KIND_PRIORITY, candidate, self.priority, |b| *b)
    }

    fn ordinary_overlap(&self, candidate: TextBounds, with_map: bool) -> i64 {
        self.count_probe(2);
        let symbols = self
            .grid
            .symbol_sum(candidate)
            .saturating_add(self.grid.overlap_sum(
                BLOCK_KIND_SYMBOL,
                candidate,
                self.symbols,
                |b| *b,
            ));
        let labels = if with_map {
            self.grid
                .overlap_sum(BLOCK_KIND_LABEL, candidate, self.labels, |(_, b)| *b)
        } else {
            0
        };
        self.grid
            .overlap_sum(BLOCK_KIND_PLACED, candidate, self.placed, |b| *b)
            .saturating_add(symbols)
            .saturating_add(labels)
    }

    #[cfg(any(test, feature = "test-support"))]
    fn symbol_or_placed_blocks(&self, bounds: TextBounds) -> bool {
        self.count_probe(0);
        self.grid.symbol_in_whole_cell(bounds)
            || self
                .grid
                .any_overlap(BLOCK_KIND_PLACED, bounds, self.placed, |b| *b)
            || self.grid.symbol_sum(bounds) > 0
            || self
                .grid
                .any_overlap(BLOCK_KIND_SYMBOL, bounds, self.symbols, |b| *b)
    }

    fn symbol_blocks(&self, bounds: TextBounds) -> bool {
        self.count_probe(0);
        self.grid.symbol_in_whole_cell(bounds)
            || self.grid.symbol_sum(bounds) > 0
            || self
                .grid
                .any_overlap(BLOCK_KIND_SYMBOL, bounds, self.symbols, |b| *b)
    }

    fn placed_blocks(&self, bounds: TextBounds) -> bool {
        self.count_probe(0);
        self.grid
            .any_overlap(BLOCK_KIND_PLACED, bounds, self.placed, |b| *b)
    }

    fn priority_or_placed_blocks(&self, bounds: TextBounds) -> bool {
        self.count_probe(1);
        self.grid
            .any_overlap(BLOCK_KIND_PRIORITY, bounds, self.priority, |b| *b)
            || self
                .grid
                .any_overlap(BLOCK_KIND_PLACED, bounds, self.placed, |b| *b)
    }

    fn blocked(&self, bounds: TextBounds) -> bool {
        self.count_probe(1);
        self.grid.symbol_in_whole_cell(bounds)
            || self
                .grid
                .any_overlap(BLOCK_KIND_PRIORITY, bounds, self.priority, |b| *b)
            || self
                .grid
                .any_overlap(BLOCK_KIND_PLACED, bounds, self.placed, |b| *b)
            || self.grid.symbol_sum(bounds) > 0
            || self
                .grid
                .any_overlap(BLOCK_KIND_SYMBOL, bounds, self.symbols, |b| *b)
    }

    fn leader_crosses(
        &self,
        center: (i32, i32),
        candidate: TextBounds,
        level: LeaderLevel,
    ) -> bool {
        if level == LeaderLevel::Off {
            return false;
        }
        let line = leader_line_of(center, candidate);
        let query = line_query(line);
        let on_a_block = self.grid.any_listed(BLOCK_KIND_PLACED, query, |id| {
            self.placed
                .get(id)
                .is_some_and(|&b| line_crosses_block(line, b))
        });
        on_a_block
            || self.grid.any_listed(BLOCK_KIND_LEADER, candidate, |id| {
                self.leaders
                    .get(id)
                    .is_some_and(|&l| line_crosses_block(l, candidate))
            })
            || (level == LeaderLevel::Lines
                && self.grid.any_listed(BLOCK_KIND_LEADER, query, |id| {
                    self.leaders
                        .get(id)
                        .is_some_and(|&l| oa_display::core::block_places::segments_cross(line, l))
                }))
    }

    fn previous_place(&self, address: u32) -> Option<usize> {
        self.places
            .binary_search_by_key(&address, |&(a, _)| a)
            .ok()
            .and_then(|at| self.places.get(at))
            .map(|&(_, place)| usize::from(place))
    }
}

/// The places of a block about its symbol, ring by ring (see [`oa_display::core::block_places`]): the
/// standard place (east, 30 px out) and the places nearer than the old 60 px ring come first, so a
/// block is drawn beside its symbol and only a block whose places are taken goes farther.
pub const BLOCK_PLACEMENT_DIRECTIONS: [(i32, i32); 8] = oa_display::core::block_places::DIRECTIONS;

pub const BLOCK_PLACEMENT_BASE_DISTANCES_PX: [i32; 4] = oa_display::core::block_places::RINGS_PX;

pub const BLOCK_PLACEMENT_FALLBACK_PX: i32 = oa_display::core::block_places::OUTER_RING_PX;

/// The base rings of every direction plus at most eight outer-ring candidates.
pub const BLOCK_PLACEMENT_MAX_CANDIDATES: usize =
    BLOCK_PLACEMENT_DIRECTIONS.len() * (BLOCK_PLACEMENT_BASE_DISTANCES_PX.len() + 1);

/// The best of the candidate positions around `center` for a block `width` by `height`, with the
/// map labels counted as soft costs when `with_map` is set.
pub fn place_block_bounds(
    center: (i32, i32),
    width: i32,
    height: i32,
    scene: &impl BlockObstacles,
    (with_map, capped): (bool, bool),
    projection: &Projection,
) -> TextBounds {
    let (x, y) = (center.0 / 16, center.1 / 16);
    let view = TextBounds {
        x0: 2,
        y0: i32::try_from(projection.top_inset)
            .unwrap_or(i32::MAX)
            .saturating_add(2),
        x1: i32::try_from(projection.width)
            .unwrap_or(i32::MAX)
            .saturating_sub(2),
        y1: i32::try_from(projection.height)
            .unwrap_or(i32::MAX)
            .saturating_sub(2),
    };
    let mut best = TextBounds {
        x0: 0,
        y0: 0,
        x1: 0,
        y1: 0,
    };
    let mut best_cost = None;
    let score_candidate = |dx: i32, dy: i32, distance: i32, best_cost: Option<(i64, i64, i64)>| {
        let x0 = x + dx * distance
            - if dx < 0 {
                width
            } else if dx == 0 {
                width / 2
            } else {
                0
            };
        let y0 = y + dy * distance
            - if dy < 0 {
                height
            } else if dy == 0 {
                height / 2
            } else {
                0
            };
        let candidate = TextBounds {
            x0,
            y0,
            x1: x0.saturating_add(width),
            y1: y0.saturating_add(height),
        };
        let outside =
            overlap_area(candidate, candidate).saturating_sub(overlap_area(candidate, view));
        let priority_overlap = scene.priority_overlap(candidate);
        let outside = outside.saturating_mul(1000);
        // The costs compare in order, so a candidate that already loses on the first two cannot
        // win and need not have the third measured.
        if let Some(best) = best_cost {
            if (priority_overlap, outside) > (best.0, best.1) {
                return None;
            }
        }
        let ordinary_overlap = scene.ordinary_overlap(candidate, with_map);
        // Warning text is a hard exclusion; ordinary scene collisions remain soft costs.
        let cost = (priority_overlap, outside, ordinary_overlap);
        Some((candidate, cost))
    };
    'base: for distance in BLOCK_PLACEMENT_BASE_DISTANCES_PX {
        for (dx, dy) in BLOCK_PLACEMENT_DIRECTIONS {
            // No cost is below (0, 0, 0), so once it is held no later candidate can replace it.
            if best_cost == Some((0, 0, 0)) {
                break 'base;
            }
            if capped && !place_in_reach(dx, dy, distance) {
                continue;
            }
            let Some((candidate, cost)) = score_candidate(dx, dy, distance, best_cost) else {
                continue;
            };
            if best_cost.is_none_or(|best| cost < best) {
                best = candidate;
                best_cost = Some(cost);
            }
        }
    }
    // A clear base placement is unchanged; unresolved text/symbol overlap gets one bounded ring.
    if !capped && best_cost.is_some_and(|cost| cost != (0, 0, 0)) {
        for (dx, dy) in BLOCK_PLACEMENT_DIRECTIONS {
            let Some((candidate, cost)) =
                score_candidate(dx, dy, BLOCK_PLACEMENT_FALLBACK_PX, best_cost)
            else {
                continue;
            };
            if best_cost.is_none_or(|best| cost < best) {
                best = candidate;
                best_cost = Some(cost);
            }
        }
    }
    best
}

/// The area a block may lie in, as [`first_clear_searched`] and [`place_block_bounds`] take it.
pub fn placement_view(projection: &Projection) -> TextBounds {
    TextBounds {
        x0: 2,
        y0: i32::try_from(projection.top_inset)
            .unwrap_or(i32::MAX)
            .saturating_add(2),
        x1: i32::try_from(projection.width)
            .unwrap_or(i32::MAX)
            .saturating_sub(2),
        y1: i32::try_from(projection.height)
            .unwrap_or(i32::MAX)
            .saturating_sub(2),
    }
}

/// Whether every candidate place of a block `width` by `height` about `center` (the 16 base
/// places and the 8 of the outer ring, as [`first_clear_block_bounds`] tries them) is not wholly
/// in the view, or has a symbol or a placed block on it. Then none is clear whatever the warning
/// text is. It stays so in a pass with the same symbols and view (top inset, width, height) and
/// the same placed blocks first, since a place taken by a block stays taken while that block is.
#[cfg(any(test, feature = "test-support"))]
pub fn every_place_is_taken(
    center: (i32, i32),
    (width, height): (i32, i32),
    scene: &impl BlockObstacles,
    (projection, capped): (&Projection, bool),
) -> bool {
    let view = placement_view(projection);
    let (x, y) = (center.0 / 16, center.1 / 16);
    let taken = |dx: i32, dy: i32, distance: i32| {
        let x0 = x + dx * distance
            - if dx < 0 {
                width
            } else if dx == 0 {
                width / 2
            } else {
                0
            };
        let y0 = y + dy * distance
            - if dy < 0 {
                height
            } else if dy == 0 {
                height / 2
            } else {
                0
            };
        let candidate = TextBounds {
            x0,
            y0,
            x1: x0.saturating_add(width),
            y1: y0.saturating_add(height),
        };
        let outside =
            overlap_area(candidate, candidate).saturating_sub(overlap_area(candidate, view));
        outside != 0 || scene.symbol_or_placed_blocks(candidate)
    };
    BLOCK_PLACEMENT_DIRECTIONS.into_iter().all(|(dx, dy)| {
        BLOCK_PLACEMENT_BASE_DISTANCES_PX
            .into_iter()
            .chain([BLOCK_PLACEMENT_FALLBACK_PX])
            .all(|distance| {
                (capped && !place_in_reach(dx, dy, distance)) || taken(dx, dy, distance)
            })
    })
}

/// The candidate places of a block, numbered `ring * 8 + direction` (the outer ring last): the bounds of the place `bit`
/// of a block `width` by `height` about `center`.
pub fn place_candidate(center: (i32, i32), width: i32, height: i32, bit: usize) -> TextBounds {
    let (dx, dy) = BLOCK_PLACEMENT_DIRECTIONS
        .get(bit % BLOCK_PLACEMENT_DIRECTIONS.len())
        .copied()
        .unwrap_or((1, 0));
    let distance = BLOCK_PLACEMENT_BASE_DISTANCES_PX
        .into_iter()
        .chain([BLOCK_PLACEMENT_FALLBACK_PX])
        .nth(bit / BLOCK_PLACEMENT_DIRECTIONS.len())
        .unwrap_or(BLOCK_PLACEMENT_FALLBACK_PX);
    let (x, y) = (center.0 / 16, center.1 / 16);
    let x0 = x + dx * distance
        - if dx < 0 {
            width
        } else if dx == 0 {
            width / 2
        } else {
            0
        };
    let y0 = y + dy * distance
        - if dy < 0 {
            height
        } else if dy == 0 {
            height / 2
        } else {
            0
        };
    TextBounds {
        x0,
        y0,
        x1: x0.saturating_add(width),
        y1: y0.saturating_add(height),
    }
}

/// Set in the place mask of a block held to the leader cap.
pub const CAPPED_MASK: u64 = 1 << 63;

/// Whether the place `bit` is within the leader cap.
pub fn bit_in_reach(bit: usize) -> bool {
    let at = |n: usize| {
        BLOCK_PLACEMENT_DIRECTIONS
            .get(n % BLOCK_PLACEMENT_DIRECTIONS.len())
            .copied()
    };
    let distance = BLOCK_PLACEMENT_BASE_DISTANCES_PX
        .get(bit / BLOCK_PLACEMENT_DIRECTIONS.len())
        .copied()
        .unwrap_or(BLOCK_PLACEMENT_FALLBACK_PX);
    at(bit).is_some_and(|(dx, dy)| place_in_reach(dx, dy, distance))
}

/// The rings of candidate places of a block: the base distances and the outer one.
pub const RINGS_WITH_OUTER: usize = BLOCK_PLACEMENT_BASE_DISTANCES_PX.len() + 1;

/// Whether the place `bit` is not wholly in the view.
pub fn place_is_outside(candidate: TextBounds, view: TextBounds) -> bool {
    overlap_area(candidate, candidate).saturating_sub(overlap_area(candidate, view)) != 0
}

/// The places of a block that are taken by the view or a symbol, one bit for each of the 40
/// candidate places (bit `ring * 8 + direction`, the outer ring last): the
/// place is not wholly in the view, or a symbol is on it. This is all of what takes a place
/// that stays the same while the symbols and the view do; placed blocks and warning text come
/// and go and are asked of the scene for the places left. For a `capped` block the places beyond
/// the leader cap are set without being asked, since its search never tries them, and bit 63 says
/// so ([`CAPPED_MASK`]): the mask of a block that is not capped is not the same.
pub fn view_symbol_mask(
    center: (i32, i32),
    (width, height): (i32, i32),
    scene: &impl BlockObstacles,
    projection: &Projection,
    capped: bool,
) -> u64 {
    let view = placement_view(projection);
    let mut mask = if capped { CAPPED_MASK } else { 0 };
    for bit in 0..BLOCK_PLACEMENT_MAX_CANDIDATES {
        if capped && !bit_in_reach(bit) {
            mask |= 1u64 << bit;
            continue;
        }
        let candidate = place_candidate(center, width, height, bit);
        if place_is_outside(candidate, view) || scene.symbol_blocks(candidate) {
            mask |= 1u64 << bit;
        }
    }
    mask
}

/// [`every_place_is_taken`] with the places the view or a symbol take known (`taken`, from
/// [`view_symbol_mask`]): every other place must have a placed block on it.
pub fn every_place_is_taken_given(
    taken: u64,
    center: (i32, i32),
    width: i32,
    height: i32,
    scene: &impl BlockObstacles,
) -> bool {
    (0..BLOCK_PLACEMENT_MAX_CANDIDATES).all(|bit| {
        taken & (1u64 << bit) != 0
            || scene.placed_blocks(place_candidate(center, width, height, bit))
    })
}

/// What a search for the first clear place also asks.
pub struct ClearSearch<F: Fn(TextBounds) -> u8> {
    /// The places the view or a symbol takes ([`view_symbol_mask`]), when known.
    pub taken: Option<u64>,
    /// Places known to be taken, which are not tried; the others may be taken too.
    pub skip: u64,
    /// Whether a place beyond the leader cap is skipped.
    pub capped: bool,
    /// The place the block had last time, which is tried first in its ring.
    pub previous: Option<usize>,
    /// Asked of a place clear of everything else: 0 for a place the caller wants, 1 for one it
    /// takes when none is wanted, 2 for one it takes when there is no other. The first place of
    /// the lowest rank is found.
    pub rank: F,
}

/// The first candidate position, in the order [`place_block_bounds`] tries them, that is wholly in
/// view and touches no warning text, placed block or symbol; none when every one does. The rings
/// are tried nearest first and the outer one last. This is what [`place_block_bounds`] returns
/// without the map labels whenever that result is a clear place (its cost is then (0, 0, 0), which
/// no other candidate beats, and the first holder keeps it), and a block whose best place is not
/// clear is shortened or left off, so the place is not needed. Each candidate is tested for a
/// single hit, with no sum.
#[cfg(any(test, feature = "test-support"))]
pub fn first_clear_block_bounds(
    center: (i32, i32),
    width: i32,
    height: i32,
    scene: &impl BlockObstacles,
    projection: &Projection,
    (taken, capped): (Option<u64>, bool),
) -> Option<TextBounds> {
    let search = ClearSearch {
        taken,
        skip: 0,
        capped,
        previous: None,
        rank: |_| 0,
    };
    first_clear_searched(center, (width, height), scene, projection, &search).map(|(at, _)| at)
}

/// [`first_clear_block_bounds`] with a [`ClearSearch`]: the clear place and its number.
pub fn first_clear_searched(
    center: (i32, i32),
    (width, height): (i32, i32),
    scene: &impl BlockObstacles,
    projection: &Projection,
    search: &ClearSearch<impl Fn(TextBounds) -> u8>,
) -> Option<(TextBounds, usize)> {
    let view = placement_view(projection);
    // With the places the view or a symbol take known, those are skipped and the others are asked
    // only for warning text and placed blocks: the same answer as `blocked` gives for them.
    let clear = |bit: usize| {
        if search.skip & (1u64 << bit) != 0 {
            return None;
        }
        let (dx, dy) = *BLOCK_PLACEMENT_DIRECTIONS.get(bit % BLOCK_PLACEMENT_DIRECTIONS.len())?;
        let distance = *BLOCK_PLACEMENT_BASE_DISTANCES_PX
            .get(bit / BLOCK_PLACEMENT_DIRECTIONS.len())
            .unwrap_or(&BLOCK_PLACEMENT_FALLBACK_PX);
        if search.capped && !place_in_reach(dx, dy, distance) {
            return None;
        }
        let candidate = place_candidate(center, width, height, bit);
        let free = match search.taken {
            Some(taken) => {
                taken & (1u64 << bit) == 0 && !scene.priority_or_placed_blocks(candidate)
            }
            None => !place_is_outside(candidate, view) && !scene.blocked(candidate),
        };
        free.then_some(candidate)
    };
    // The first place of each rank below the wanted one, kept while the search goes on for a
    // wanted one; each place is tested against the scene once.
    let mut fallback: [Option<(TextBounds, usize)>; 2] = [None, None];
    for ring in 0..RINGS_WITH_OUTER {
        for direction in oa_display::core::block_places::ring_order(ring, search.previous) {
            let bit = ring * BLOCK_PLACEMENT_DIRECTIONS.len() + direction;
            if let Some(found) = clear(bit) {
                let rank = usize::from((search.rank)(found));
                match fallback.get_mut(rank.wrapping_sub(1)) {
                    None => return Some((found, bit)),
                    Some(slot) => {
                        slot.get_or_insert((found, bit));
                    }
                }
            }
        }
    }
    fallback.into_iter().flatten().next()
}

pub fn block_bounds_in_view(projection: &Projection, bounds: TextBounds) -> bool {
    let left = 2;
    let top = i32::try_from(projection.top_inset)
        .unwrap_or(i32::MAX)
        .saturating_add(2);
    let right = i32::try_from(projection.width)
        .unwrap_or(i32::MAX)
        .saturating_sub(2);
    let bottom = i32::try_from(projection.height)
        .unwrap_or(i32::MAX)
        .saturating_sub(2);
    bounds.x0 >= left && bounds.y0 >= top && bounds.x1 <= right && bounds.y1 <= bottom
}

/// What a shortened form of a block keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Form {
    /// The rows kept, a bit for each from the first (the lowest bit); 0 where there is no form.
    pub rows: u8,
    /// The last row kept is the tag row, and only the part of it about the altitude
    /// ([`oa_display::core::traffic::altitude_doubts_of`]).
    pub altitude_doubts: bool,
}

/// A block shortened by the placer: what it keeps, the rows closed up under the first, and its box.
/// Its last row ends in [`MORE_MARK`] when its aircraft is in an alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reduced {
    pub bounds: TextBounds,
    pub form: Form,
}

/// The offset of the tag row of a drawn block, if it has one. A one-row block is a tag row or an
/// altitude; in a longer block the first row is a callsign or an altitude, never a tag row.
pub fn tag_row(list: &DisplayList, group: &BlockGroup) -> Result<Option<usize>, String> {
    let (start, end) = block_group_text_span(group)?;
    let skip = usize::from(end.saturating_sub(start) > 1);
    Ok((start.saturating_add(skip)..end)
        .find(|&row| is_tag_line(text_at(list, row)))
        .map(|row| row - start))
}

/// The most shortened forms a block has.
pub const REDUCED_FORMS: usize = 4;

/// The offsets of the callsign and the altitude in a full block whose first row is its alert tags.
const ALERTED_CALLSIGN: usize = 1;
const ALERTED_ALTITUDE: usize = 2;

/// The rows of the full block of an aircraft in an alert, by their offset from its first, the alert tags.
struct AlertedRows {
    /// How many rows it has.
    rows: usize,
    /// The tag row, and whether all of it, some of it or none of it is about the altitude.
    doubts: Option<(usize, AboutAltitude)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AboutAltitude {
    All,
    Part,
    Nothing,
}

/// The rows of a block that leads with alert tags and has a callsign; `None` for one that has none (an
/// altitude-only, symbol-only or suspended block's).
fn alerted_rows(list: &DisplayList, group: &BlockGroup) -> Result<Option<AlertedRows>, String> {
    let (start, end) = block_group_text_span(group)?;
    let rows = end.saturating_sub(start);
    let tags = |row: usize| row < rows && is_tag_line(text_at(list, start + row));
    // A callsign has the altitude after it; an altitude has the tag row after it, or nothing.
    if rows <= ALERTED_ALTITUDE || tags(ALERTED_ALTITUDE) {
        return Ok(None);
    }
    let doubts = if tags(ALERTED_ALTITUDE + 1) {
        let row = start + ALERTED_ALTITUDE + 1;
        let (_, part) = oa_display::core::traffic::altitude_doubts_of(list, row)
            .ok_or("a tag row under an alert has no altitude part")?;
        let about = if part == 0 {
            AboutAltitude::Nothing
        } else if list.texts.len.get(row) == Some(&part) {
            AboutAltitude::All
        } else {
            AboutAltitude::Part
        };
        Some((ALERTED_ALTITUDE + 1, about))
    } else {
        None
    };
    Ok(Some(AlertedRows { rows, doubts }))
}

/// The shortened forms of a block, in the order they are tried; those it has not are empty.
///
/// The first form of a full block (a callsign row, then an altitude row, then the tag row when there
/// is one, then more rows) drops line 3 (the ID and the speed) and the Mode A line, so the
/// callsign, the altitude and every doubt tag stay. That is the only one of a block with no alert. An
/// altitude-only or symbol-only block with no alert has nothing but its tags and its altitude, so it
/// cannot be shortened.
///
/// A full block with an alert has its row of alert tags first, and must not be lost. Where that form
/// has no place it gives up, in turn, the doubt tags that are not about the altitude, the callsign, and
/// last the altitude with its doubts, for the callsign again. An altitude never stands without a doubt
/// about it. An altitude that is not known is not kept in the callsign's place. An altitude-only or
/// symbol-only block with an alert is not shortened either: the places it then found put more leader lines
/// through blocks than OA-DSP-149 allows.
pub fn reduced_forms(
    list: &DisplayList,
    group: &BlockGroup,
) -> Result<[Form; REDUCED_FORMS], String> {
    let whole = |rows: u8| Form {
        rows,
        ..Form::default()
    };
    let none = Form::default();
    let (start, end) = block_group_text_span(group)?;
    let rows = end.saturating_sub(start);
    if !block_alerted(group) {
        if rows < 2 || is_tag_line(text_at(list, start + 1)) {
            return Ok([none; REDUCED_FORMS]);
        }
        let kept = if rows > 2 && is_tag_line(text_at(list, start + 2)) {
            3
        } else {
            2
        };
        let first = if kept < rows {
            whole((1 << kept) - 1)
        } else {
            none
        };
        return Ok([first, none, none, none]);
    }
    let Some(block) = alerted_rows(list, group)? else {
        return Ok([none; REDUCED_FORMS]);
    };
    let bit = |row: usize| 1u8 << row;
    let named = 1 | bit(ALERTED_CALLSIGN);
    let every = named | bit(ALERTED_ALTITUDE) | block.doubts.map_or(0, |(row, _)| bit(row));
    // The altitude with the doubts about it and nothing else of the tag row.
    let altitude = match block.doubts {
        Some((row, about)) if about != AboutAltitude::Nothing => Form {
            rows: bit(ALERTED_ALTITUDE) | bit(row),
            altitude_doubts: true,
        },
        _ => whole(bit(ALERTED_ALTITUDE)),
    };
    let with = |rows: u8| Form {
        rows: rows | altitude.rows,
        ..altitude
    };
    let doubts_go = block
        .doubts
        .is_some_and(|(_, about)| about != AboutAltitude::All);
    let known = text_at(list, start + ALERTED_ALTITUDE)
        .bytes()
        .any(|b| b.is_ascii_digit());
    Ok([
        if every.count_ones() as usize == block.rows {
            none
        } else {
            whole(every)
        },
        if doubts_go { with(named) } else { none },
        if known { with(1) } else { none },
        whole(named),
    ])
}

/// The rows `form` keeps of the block, each with the place of its text in the list as it is drawn:
/// the last one longer by the mark when the block has an alert.
fn form_rows<'a>(
    list: &'a DisplayList,
    group: &BlockGroup,
    form: Form,
) -> Result<impl Iterator<Item = Result<(usize, u32, u32), String>> + 'a, String> {
    let (start, end) = block_group_text_span(group)?;
    let more = if block_alerted(group) {
        MORE_MARK.len()
    } else {
        0
    };
    let more = u32::try_from(more).map_err(|_| "the mark is too long")?;
    let last = form.rows.checked_ilog2().map_or(0, |bit| bit as usize);
    Ok((start..end)
        .enumerate()
        .filter(move |&(offset, _)| (form.rows >> offset) & 1 == 1)
        .map(move |(offset, row)| {
            let (at, len) = if form.altitude_doubts && offset == last {
                oa_display::core::traffic::altitude_doubts_of(list, row)
                    .ok_or("a tag row under an alert has no altitude part")?
            } else {
                (
                    *list.texts.start.get(row).ok_or("missing block row text")?,
                    *list.texts.len.get(row).ok_or("missing block row length")?,
                )
            };
            Ok((row, at, if offset == last { len + more } else { len }))
        }))
}

/// The row pitch of a block, 1/16 pixel, from its first text row: it follows the block's text size
/// (14 px at 10 px).
fn pitch_x16(list: &DisplayList, start: usize) -> Result<i32, String> {
    let size = *list.texts.size.get(start).ok_or("missing block row size")?;
    Ok(oa_display::core::traffic::block_pitch(size) * 16)
}

/// The block shortened to `form` ([`reduced_forms`]), where it is drawn.
pub fn reduced_to(list: &DisplayList, group: &BlockGroup, form: Form) -> Result<Reduced, String> {
    let (start, _) = block_group_text_span(group)?;
    let pitch = pitch_x16(list, start)?;
    let mut bounds: Option<TextBounds> = None;
    for (place, row) in (0..).zip(form_rows(list, group, form)?) {
        let (_, at, len) = row?;
        let text = usize::try_from(at)
            .ok()
            .zip(usize::try_from(len).ok())
            .and_then(|(at, len)| list.text.get(at..at.checked_add(len)?))
            .ok_or("a shortened block's text is not in the list")?;
        let row = text_row_bounds_for(list, start, text)?;
        let down = place * pitch / 16;
        bounds = Some(match bounds {
            None => row,
            Some(b) => TextBounds {
                x0: b.x0.min(row.x0),
                y0: b.y0,
                x1: b.x1.max(row.x1),
                y1: row.y1 + down,
            },
        });
    }
    Ok(Reduced {
        bounds: bounds.ok_or("a shortened block with no row")?,
        form,
    })
}

/// The first shortened form of the block, if it has one.
#[cfg(any(test, feature = "test-support"))]
pub fn reduced_block(list: &DisplayList, group: &BlockGroup) -> Result<Option<Reduced>, String> {
    match reduced_forms(list, group)?
        .into_iter()
        .find(|form| form.rows != 0)
    {
        Some(form) => reduced_to(list, group, form).map(Some),
        None => Ok(None),
    }
}

/// Places data blocks in a clear in-view candidate, then tries the renderer's validated first
/// callsign row; if neither fits, only the target symbol remains and the shared strip reports it.
/// Colliding map labels yield. Work is bounded by the profile's track cap and text-row limit.
/// The rows of each block are the ones the traffic build recorded in `spans`, never found again by
/// their position, so two blocks that sit one row pitch apart cannot take each other's rows.
pub fn collect_block_groups(
    list: &DisplayList,
    projection: &Projection,
    targets: &oa_display::core::traffic::TargetColumns<'_>,
    symbol_only: &[u32],
    spans: &BlockSpans,
) -> Result<Vec<BlockGroup>, String> {
    let mut groups = Vec::new();
    collect_block_groups_into(list, projection, (targets, symbol_only, spans), &mut groups)?;
    Ok(groups)
}

/// `collect_block_groups` into `groups`, emptied first, so a pass refills the buffer the pass
/// before it left.
pub fn collect_block_groups_into(
    list: &DisplayList,
    projection: &Projection,
    (targets, symbol_only, spans): (
        &oa_display::core::traffic::TargetColumns<'_>,
        &[u32],
        &BlockSpans,
    ),
    groups: &mut Vec<BlockGroup>,
) -> Result<(), String> {
    groups.clear();
    groups.reserve(targets.addr.len());
    for (source, &address) in targets.addr.iter().enumerate() {
        let lat = *targets
            .lat_e7
            .get(source)
            .ok_or("missing target latitude")?;
        let lon = *targets
            .lon_e7
            .get(source)
            .ok_or("missing target longitude")?;
        let Some(center) = project(projection, lat, lon) else {
            return Err("displayed target cannot be projected for block layout".into());
        };
        // A `SymbolOnly` target is drawn without a data block by design; a Full or AltitudeOnly
        // target without one is still an error.
        if symbol_only.binary_search(&address).is_ok() {
            continue;
        }
        let Some((start, rows)) = block_span(spans, source) else {
            return Err("displayed target has no corresponding data block".into());
        };
        let end = start.saturating_add(rows);
        if end > list.texts.x.len()
            || (start..end).any(|row| list.texts.layer.get(row) != Some(&LAYER_BLOCK))
        {
            return Err("displayed target's data block is not in the display list".into());
        }
        let original = block_bounds(list, start, end)?;
        let mut original_lengths = [0u8; MAX_BLOCK_LINES];
        for (offset, row) in (start..end).enumerate() {
            let len = *list.texts.len.get(row).ok_or("missing block row length")?;
            *original_lengths
                .get_mut(offset)
                .ok_or("traffic block has more rows than a block can")? =
                u8::try_from(len).map_err(|_| "traffic block text row is too long")?;
        }
        groups.push(BlockGroup {
            address,
            start: u32::try_from(start).map_err(|_| "traffic block start exceeds u32")?,
            end: u32::try_from(end).map_err(|_| "traffic block end exceeds u32")?,
            center,
            original,
            original_lengths,
            taken_by: if block_alert(spans, source) {
                ALERTED
            } else {
                0
            },
        });
    }
    groups.sort_unstable_by_key(|group| group.address);
    Ok(())
}

/// The cached `groups` with their bounds read again from the list, into `refreshed`, emptied first.
pub fn refresh_block_groups(
    list: &mut DisplayList,
    groups: &[BlockGroup],
    refreshed: &mut Vec<BlockGroup>,
) -> Result<(), String> {
    refreshed.clear();
    refreshed.reserve(groups.len());
    for group in groups {
        let (start, end) = block_group_text_span(group)?;
        if start >= end || end > list.texts.x.len() || end - start > group.original_lengths.len() {
            return Err("cached traffic block span is invalid".into());
        }
        restore_block_group_lengths(list, group, start, end)?;
        if group.taken_by & EDITED != 0 {
            restore_edited_rows(list, group, start, end)?;
        }
        let x = *list
            .texts
            .x
            .get(start)
            .ok_or("missing block x coordinate")?;
        let y = *list
            .texts
            .y
            .get(start)
            .ok_or("missing block y coordinate")?;
        let pitch = pitch_x16(list, start)?;
        for row in start..end {
            let offset = i32::try_from(row - start).map_err(|_| "block row offset")?;
            let expected_y = y
                .checked_add(
                    offset
                        .checked_mul(pitch)
                        .ok_or("block row pitch overflow")?,
                )
                .ok_or("block row y overflow")?;
            let row_x = *list.texts.x.get(row).ok_or("missing block row x")?;
            let row_y = *list.texts.y.get(row).ok_or("missing block row y")?;
            if list.texts.layer.get(row) != Some(&LAYER_BLOCK) || row_x != x || row_y != expected_y
            {
                return Err("cached traffic block rows are inconsistent".into());
            }
        }
        refreshed.push(BlockGroup {
            original: block_bounds(list, start, end)?,
            taken_by: group.taken_by & !EDITED,
            ..*group
        });
    }
    Ok(())
}

/// Puts the rows of a block with an alert back one pitch apart, and its tag row back on the text the
/// build gave it, after a pass drew it closed up or with the part about the altitude alone; the
/// lengths are back already. The build leaves [`MORE_MARK`] after the text of each row, so a row up to
/// and with the tag row starts one mark past the end of the one before it; the tag row drawn in part
/// is the one that starts its own length and a mark further on.
fn restore_edited_rows(
    list: &mut DisplayList,
    group: &BlockGroup,
    start: usize,
    end: usize,
) -> Result<(), String> {
    let mark = u32::try_from(MORE_MARK.len()).map_err(|_| "the mark is too long")?;
    let pitch = pitch_x16(list, start)?;
    let mut y = *list.texts.y.get(start).ok_or("missing block row y")?;
    let mut text = *list
        .texts
        .start
        .get(start)
        .ok_or("missing block row text")?;
    let mut in_order = true;
    for (row, &length) in (start..end).zip(&group.original_lengths) {
        let own = text.saturating_add(u32::from(length)).saturating_add(mark);
        let at = list
            .texts
            .start
            .get_mut(row)
            .ok_or("missing block row text")?;
        if in_order && *at != text {
            in_order = false;
            if *at == own {
                *at = text;
            }
        }
        text = own;
        *list.texts.y.get_mut(row).ok_or("missing block row y")? = y;
        y = y.saturating_add(pitch);
    }
    Ok(())
}

pub fn restore_block_group_lengths(
    list: &mut DisplayList,
    group: &BlockGroup,
    start: usize,
    end: usize,
) -> Result<(), String> {
    if start >= end || end - start > group.original_lengths.len() {
        return Err("cached traffic block text lengths are invalid".into());
    }
    for row in start..end {
        let length = *group
            .original_lengths
            .get(row - start)
            .ok_or("cached traffic block length is absent")?;
        *list
            .texts
            .len
            .get_mut(row)
            .ok_or("cached traffic block text row is absent")? = u32::from(length);
    }
    Ok(())
}

pub fn map_text_layer(layer: u8) -> bool {
    matches!(layer, LAYER_ARTCC_HIGH | LAYER_TEXT)
}

pub fn text_row_bounds(list: &DisplayList, row: usize) -> Result<TextBounds, String> {
    text_row_bounds_for(list, row, text_at(list, row))
}

/// The pixel bounds of the rectangle `row`, with the clearance a text has: `None` for a row the list
/// does not hold.
pub fn rect_row_bounds(list: &DisplayList, row: usize) -> Option<TextBounds> {
    let at = |v: &[i32]| v.get(row).copied();
    let (x0, x1) = (at(&list.rects.x0)?, at(&list.rects.x1)?);
    let (y0, y1) = (at(&list.rects.y0)?, at(&list.rects.y1)?);
    // Sixteenths to whole pixels, outward, and the two pixels of clearance of a text's bounds.
    let lo = |a: i32, b: i32| (a.min(b) >> 4).saturating_sub(2);
    let hi = |a: i32, b: i32| ((a.max(b) + 15) >> 4).saturating_add(2);
    Some(TextBounds {
        x0: lo(x0, x1),
        y0: lo(y0, y1),
        x1: hi(x0, x1),
        y1: hi(y0, y1),
    })
}

/// The bounds `row` would have if it showed `text` (a shortened form of its own).
pub fn text_row_bounds_for(
    list: &DisplayList,
    row: usize,
    text: &str,
) -> Result<TextBounds, String> {
    let x = *list.texts.x.get(row).ok_or("missing text x")?;
    let y = *list.texts.y.get(row).ok_or("missing text y")?;
    let size = *list.texts.size.get(row).ok_or("missing text size")?;
    let align = *list.texts.align.get(row).ok_or("missing text alignment")?;
    Ok(font::text_block_bounds_px(
        (x, y),
        size,
        align,
        text.chars().count(),
        1,
        u32::from(size).saturating_add(2),
    ))
}

/// The map text rows of the list, in the grid's buffer kept from the last pass.
pub fn take_map_rows(
    list: &DisplayList,
    grid: &mut BlockGrid,
) -> Result<Vec<(usize, TextBounds)>, String> {
    let mut map_rows = std::mem::take(&mut grid.spare_map_rows);
    fill_map_text_rows(list, &mut map_rows)?;
    Ok(map_rows)
}

pub fn fill_map_text_rows(
    list: &DisplayList,
    map_rows: &mut Vec<(usize, TextBounds)>,
) -> Result<(), String> {
    if list.texts.x.len() > 100_000 || !display_list_columns_consistent(list) {
        return Err("scope text evidence budget exceeded".into());
    }
    map_rows.clear();
    for row in 0..list.texts.x.len() {
        let layer = *list.texts.layer.get(row).ok_or("missing text layer")?;
        if !map_text_layer(layer) || text_at(list, row).is_empty() {
            continue;
        }
        map_rows.push((row, text_row_bounds(list, row)?));
    }
    Ok(())
}

pub fn collect_priority_text_bounds(
    list: &DisplayList,
    start: usize,
    keep_out: (usize, usize),
) -> Result<Vec<TextBounds>, String> {
    if list.texts.x.len() > 100_000
        || start > list.texts.x.len()
        || !display_list_columns_consistent(list)
    {
        return Err("priority text evidence table is outside its bounded shape".into());
    }
    let mut bounds = Vec::new();
    for row in 0..list.texts.x.len() {
        let layer = *list
            .texts
            .layer
            .get(row)
            .ok_or("missing priority text layer")?;
        let furniture = row >= keep_out.0 && row < keep_out.1;
        if text_at(list, row).is_empty()
            || map_text_layer(layer)
            || (layer == LAYER_BLOCK && !furniture)
            || (row < start
                && !furniture
                && layer != oa_display::core::safety::LAYER_INHIBITION_CAPTION
                && layer != LAYER_EMERGENCY)
        {
            continue;
        }
        bounds.push(text_row_bounds(list, row)?);
    }
    Ok(bounds)
}

/// The footer stamp of the frame, which a block keeps clear of like any other text: the right
/// aligned row of the block layer that lies before the blocks, `STAMP_FROM_BOTTOM_PX` up from the
/// bottom of the frame. Its text is the scope's own, so it is found by place.
pub fn footer_stamp_bounds(
    list: &DisplayList,
    projection: &Projection,
    start: usize,
) -> Result<Option<TextBounds>, String> {
    let y = i32::try_from(projection.height)
        .unwrap_or(i32::MAX)
        .saturating_sub(oa_scope_core::frame::STAMP_FROM_BOTTOM_PX)
        .saturating_mul(16);
    for row in 0..start.min(list.texts.x.len()) {
        if list.texts.layer.get(row) == Some(&LAYER_BLOCK)
            && list.texts.align.get(row) == Some(&oa_display::core::list::ALIGN_RIGHT)
            && list.texts.y.get(row) == Some(&y)
            && !text_at(list, row).is_empty()
        {
            return text_row_bounds(list, row).map(Some);
        }
    }
    Ok(None)
}

pub fn block_candidate_is_safe(
    projection: &Projection,
    bounds: TextBounds,
    scene: &impl BlockObstacles,
) -> bool {
    block_bounds_in_view(projection, bounds) && !scene.blocked(bounds)
}

/// Where one block goes.
#[derive(Clone, Copy)]
pub enum BlockChoice {
    /// The whole block, at these bounds.
    Whole(TextBounds),
    /// The block without line 3 and its Mode A line, or with less still if it has an alert
    /// ([`reduced_forms`]).
    Shortened(Reduced),
    /// Nowhere: no row is drawn, and a block that held a tag leaves a dashed outline on its symbol.
    NotPlaced,
}

/// The first clear place of a block `width` by `height`, the places in `skip` known to be taken.
/// [`place_block_bounds`] gives no place that can be used where there is none, and gives this one where
/// no map label is under it: every place before it costs more, and none costs less.
fn first_place_not_skipped(
    center: (i32, i32),
    (width, height): (i32, i32),
    scene: &impl BlockObstacles,
    projection: &Projection,
    skip: u64,
) -> Option<TextBounds> {
    (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
        .filter(|bit| skip & (1u64 << bit) == 0)
        .map(|bit| place_candidate(center, width, height, bit))
        .find(|&at| block_candidate_is_safe(projection, at, scene))
}

/// `dead`: every candidate place is taken ([`every_place_is_taken`]), so the search for a clear
/// place is skipped; it would find none. `taken`: the places the view or a symbol takes, when they are
/// known. Both are of a box of [`searched_size`], which for a block with an alert is inside the box
/// of every form of it at each place: what takes the one takes the other.
pub fn place_renderable_block(
    group: &BlockGroup,
    list: &DisplayList,
    projection: &Projection,
    scene: &impl BlockObstacles,
    dead: bool,
    taken: Option<u64>,
) -> Result<BlockChoice, String> {
    let width = group.original.x1 - group.original.x0;
    let height = group.original.y1 - group.original.y0;
    // With map labels as soft costs the candidates cost what they do without them plus their
    // overlap with labels. Where the best candidate without labels touches none, no other can beat
    // it with them (it costs the same, and every other costs at least what it did), so the same
    // one is chosen; where it touches one, the labels yield to the block. Either way the answer is
    // the best candidate without labels.
    // A block that no alert tags is held to the leader cap: a place beyond it is not tried, so the
    // search goes on to a nearer one and then to the shortened form. A block with alert tags is not
    // held to it, since it must not be lost.
    let alerted = block_alerted(group);
    let capped = !alerted;
    if alerted && dead {
        return Ok(BlockChoice::NotPlaced);
    }
    let known = taken.filter(|_| alerted);
    let taken = taken.filter(|_| !alerted);
    if !dead {
        // A place whose leader line crosses no other block or line first, then one that crosses
        // only lines, then any clear one: the nearest place of the strictest kind within reach.
        let previous = scene.previous_place(group.address);
        let by_level = |taken: Option<u64>, skip: u64| {
            let search = ClearSearch {
                taken,
                skip,
                capped,
                previous,
                rank: |at| {
                    if scene.leader_crosses(group.center, at, LeaderLevel::Lines) {
                        u8::from(scene.leader_crosses(group.center, at, LeaderLevel::Blocks)) + 1
                    } else {
                        0
                    }
                },
            };
            first_clear_searched(group.center, (width, height), scene, projection, &search)
                .map(|(at, _)| at)
        };
        let clear = by_level(taken, known.unwrap_or(0));
        #[cfg(any(test, feature = "test-support"))]
        assert_eq!(
            clear,
            by_level(None, 0),
            "the clear place found with a mask differs from the one found without"
        );
        if let Some(full) = clear {
            if block_candidate_is_safe(projection, full, scene) {
                return Ok(BlockChoice::Whole(full));
            }
        }
    }

    for form in reduced_forms(list, group)? {
        if form.rows == 0 {
            continue;
        }
        let reduced = reduced_to(list, group, form)?;
        let size = bounds_size(reduced.bounds);
        let scored = || {
            let at = (true, capped);
            place_block_bounds(group.center, size.0, size.1, scene, at, projection)
        };
        let short = if let Some(skip) = known {
            let clear = first_place_not_skipped(group.center, size, scene, projection, skip);
            let Some(clear) = clear else { continue };
            if scene.ordinary_overlap(clear, true) == 0 {
                #[cfg(any(test, feature = "test-support"))]
                assert_eq!(clear, scored(), "the first clear place is not the best one");
                clear
            } else {
                scored()
            }
        } else {
            scored()
        };
        if block_candidate_is_safe(projection, short, scene) {
            return Ok(BlockChoice::Shortened(Reduced {
                bounds: short,
                ..reduced
            }));
        }
    }
    Ok(BlockChoice::NotPlaced)
}

/// The exhaustive scene with the leader lines of the blocks placed so far and the places of last
/// time: every one tested in turn.
#[cfg(any(test, feature = "test-support"))]
pub struct LedBruteScene<'a> {
    pub brute: BruteScene<'a>,
    pub leaders: &'a [LeaderLine],
    pub places: &'a [(u32, u8)],
}

#[cfg(any(test, feature = "test-support"))]
impl BlockObstacles for LedBruteScene<'_> {
    fn priority_overlap(&self, candidate: TextBounds) -> i64 {
        self.brute.priority_overlap(candidate)
    }
    fn ordinary_overlap(&self, candidate: TextBounds, with_map: bool) -> i64 {
        self.brute.ordinary_overlap(candidate, with_map)
    }
    fn blocked(&self, bounds: TextBounds) -> bool {
        self.brute.blocked(bounds)
    }
    fn symbol_or_placed_blocks(&self, bounds: TextBounds) -> bool {
        self.brute.symbol_or_placed_blocks(bounds)
    }
    fn symbol_blocks(&self, bounds: TextBounds) -> bool {
        self.brute.symbol_blocks(bounds)
    }
    fn placed_blocks(&self, bounds: TextBounds) -> bool {
        self.brute.placed_blocks(bounds)
    }
    fn priority_or_placed_blocks(&self, bounds: TextBounds) -> bool {
        self.brute.priority_or_placed_blocks(bounds)
    }
    fn leader_crosses(
        &self,
        center: (i32, i32),
        candidate: TextBounds,
        level: LeaderLevel,
    ) -> bool {
        level != LeaderLevel::Off && {
            let line = leader_line_of(center, candidate);
            self.brute
                .obstacles
                .placed
                .iter()
                .any(|&b| line_crosses_block(line, b))
                || self
                    .leaders
                    .iter()
                    .any(|&l| line_crosses_block(l, candidate))
                || (level == LeaderLevel::Lines
                    && self
                        .leaders
                        .iter()
                        .any(|&l| oa_display::core::block_places::segments_cross(line, l)))
        }
    }
    fn previous_place(&self, address: u32) -> Option<usize> {
        self.places
            .iter()
            .find(|&&(a, _)| a == address)
            .map(|&(_, p)| usize::from(p))
    }
}

/// The scene of the group in the exhaustive placement: only the map labels near the block count.
#[cfg(any(test, feature = "test-support"))]
pub fn choose_block_exhaustively(
    group: &BlockGroup,
    list: &DisplayList,
    projection: &Projection,
    scene: &GridScene<'_>,
) -> Result<BlockChoice, String> {
    let labels = map_rows_near_block(
        scene.labels,
        group.center,
        group.original.x1 - group.original.x0,
        group.original.y1 - group.original.y0,
    );
    let scene = LedBruteScene {
        brute: BruteScene {
            obstacles: BlockPlacementObstacles {
                placed: scene.placed,
                priority: scene.priority,
            },
            symbols: scene.centers,
            labels: &labels,
        },
        leaders: scene.leaders,
        places: scene.places,
    };
    place_renderable_block(group, list, projection, &scene, false, None)
}

pub fn move_block_rows(
    list: &mut DisplayList,
    group: &BlockGroup,
    chosen: TextBounds,
) -> Result<(), String> {
    let (start, end) = block_group_text_span(group)?;
    let dx = chosen
        .x0
        .saturating_sub(group.original.x0)
        .saturating_mul(16);
    let dy = chosen
        .y0
        .saturating_sub(group.original.y0)
        .saturating_mul(16);
    for row in start..end {
        let x = list.texts.x.get_mut(row).ok_or("missing block row x")?;
        *x = x.saturating_add(dx);
        let y = list.texts.y.get_mut(row).ok_or("missing block row y")?;
        *y = y.saturating_add(dy);
    }
    Ok(())
}

/// Hides every row of the block from `from` on (at the row's own length: a zero-length row is
/// not drawn).
pub fn hide_block_rows_from(
    list: &mut DisplayList,
    group: &BlockGroup,
    from: usize,
) -> Result<(), String> {
    let (start, end) = block_group_text_span(group)?;
    for row in start.saturating_add(from)..end {
        *list
            .texts
            .len
            .get_mut(row)
            .ok_or("missing block text length")? = 0;
    }
    Ok(())
}

/// Draws a block, where it stands, in the form it was shortened to: the rows kept closed up under the
/// first, the last one with its mark, and the others hidden. Returns whether a row was moved or given
/// another text ([`EDITED`]).
pub fn apply_reduced(
    list: &mut DisplayList,
    group: &BlockGroup,
    reduced: Reduced,
) -> Result<bool, String> {
    let (start, _) = block_group_text_span(group)?;
    let pitch = pitch_x16(list, start)?;
    let mut kept = [(0usize, 0u32, 0u32); MAX_BLOCK_LINES];
    let mut count = 0usize;
    for (slot, row) in kept.iter_mut().zip(form_rows(list, group, reduced.form)?) {
        *slot = row?;
        count += 1;
    }
    hide_block_rows_from(list, group, 0)?;
    let mut y = *list.texts.y.get(start).ok_or("missing block row y")?;
    let mut edited = false;
    for &(row, at, len) in kept.iter().take(count) {
        let row_y = list.texts.y.get_mut(row).ok_or("missing block row y")?;
        edited |= *row_y != y;
        *row_y = y;
        let text = list
            .texts
            .start
            .get_mut(row)
            .ok_or("missing block row text")?;
        edited |= *text != at;
        *text = at;
        *list
            .texts
            .len
            .get_mut(row)
            .ok_or("missing block text length")? = len;
        y = y.saturating_add(pitch);
    }
    Ok(edited)
}

#[cfg(any(test, feature = "test-support"))]
pub fn map_rows_near_block(
    map_rows: &[(usize, TextBounds)],
    center: (i32, i32),
    width: i32,
    height: i32,
) -> Vec<(usize, TextBounds)> {
    let extent_x = BLOCK_PLACEMENT_FALLBACK_PX.saturating_add(width);
    let extent_y = BLOCK_PLACEMENT_FALLBACK_PX.saturating_add(height);
    let center_x = center.0 / 16;
    let center_y = center.1 / 16;
    map_rows
        .iter()
        .copied()
        .filter(|(_, bounds)| {
            bounds.x1 >= center_x.saturating_sub(extent_x)
                && bounds.x0 <= center_x.saturating_add(extent_x)
                && bounds.y1 >= center_y.saturating_sub(extent_y)
                && bounds.y0 <= center_y.saturating_add(extent_y)
        })
        .collect()
}

pub fn yield_map_labels_in_bounds(
    list: &mut DisplayList,
    map_rows: &mut [(usize, TextBounds)],
    obstacles: &[TextBounds],
) -> Result<usize, String> {
    let mut yielded = 0usize;
    for (row, bounds) in map_rows {
        if obstacles
            .iter()
            .any(|obstacle| overlap_area(*bounds, *obstacle) > 0)
        {
            let len = list
                .texts
                .len
                .get_mut(*row)
                .ok_or("missing map label text length")?;
            if *len != 0 {
                *len = 0;
                yielded = yielded
                    .checked_add(1)
                    .ok_or("map label yield count overflow")?;
            }
            *bounds = TextBounds {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            };
        }
    }
    Ok(yielded)
}

/// Yield only colliding map rows against newly appended higher-priority text. The appended range
/// is bounded by the marker and status presenters; the full text table is scanned once. The map
/// rows are read into the grid's buffer.
pub fn yield_map_labels_against_appended_text(
    list: &mut DisplayList,
    appended_start: usize,
    map_rows: &mut Vec<(usize, TextBounds)>,
) -> Result<usize, String> {
    let row_count = list.texts.x.len();
    if appended_start > row_count {
        return Err("appended text range starts after the display list".into());
    }
    fill_map_text_rows(list, map_rows)?;
    let mut obstacles = Vec::new();
    for row in 0..row_count {
        if text_at(list, row).is_empty() {
            continue;
        }
        let layer = *list
            .texts
            .layer
            .get(row)
            .ok_or("missing appended text layer")?;
        if !map_text_layer(layer)
            && (row >= appended_start
                || layer == oa_display::core::safety::LAYER_INHIBITION_CAPTION
                || layer == LAYER_EMERGENCY)
        {
            obstacles.push(text_row_bounds(list, row)?);
        }
    }
    yield_map_labels_in_bounds(list, map_rows, &obstacles)
}

/// Where one group's block goes. The tests can run the exhaustive placement in its place.
pub fn choose_block(
    group: &BlockGroup,
    list: &DisplayList,
    projection: &Projection,
    scene: &GridScene<'_>,
    dead: bool,
    taken: Option<u64>,
) -> Result<BlockChoice, String> {
    #[cfg(any(test, feature = "test-support"))]
    if scene.grid.exhaustive {
        return choose_block_exhaustively(group, list, projection, scene);
    }
    place_renderable_block(group, list, projection, scene, dead, taken)
}

/// What one declutter pass lays out and against what.
pub struct BlockPass<'a> {
    pub projection: &'a Projection,
    pub targets: &'a oa_display::core::traffic::TargetColumns<'a>,
    pub symbol_only: &'a [u32],
    /// Where the traffic build put each target's block rows.
    pub spans: &'a BlockSpans,
    pub obstacle_start: Option<usize>,
    /// The rectangle rows `[first, end)` of the weather's legend swatches: a block keeps clear of
    /// them like the legend's text (OA-DSP-189).
    pub obstacle_rects: std::ops::Range<usize>,
    /// The text rows `[first, end)` of the coast list and the status area: fixed furniture that a
    /// block keeps clear of, though they share the block layer.
    pub keep_out: (usize, usize),
}

/// The places of the block at `index` that the view or a symbol takes, as the last pass left them:
/// kept while the symbols and view are the same (the table was kept) and the block is the same
/// size; `None` when they must be made afresh.
pub fn carried_place_mask(
    grid: &BlockGrid,
    symbols_kept: bool,
    index: usize,
    (group, (width, height)): (&BlockGroup, (i32, i32)),
    scene: &impl BlockObstacles,
    (projection, capped): (&Projection, bool),
) -> Option<u64> {
    let carried = grid
        .prev_masks
        .get(index)
        .filter(|m| {
            symbols_kept
                && m.width == width
                && m.height == height
                && (m.taken & CAPPED_MASK != 0) == capped
        })
        .map(|m| m.taken);
    #[cfg(any(test, feature = "test-support"))]
    if let Some(taken) = carried {
        assert_eq!(
            taken,
            view_symbol_mask(group.center, (width, height), scene, projection, capped),
            "a kept place mask is not true in this pass"
        );
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = (group, scene, projection);
    carried
}

/// The flag for a block whose places are tested afresh (`taken_by` as [`BlockGroup`] keeps it:
/// the placed count the block was found taken after, plus one, or zero) and the places the view or
/// a symbol takes, from `carried` or made now.
pub fn fresh_taken_flag(
    carried: Option<u64>,
    (group, (width, height)): (&BlockGroup, (i32, i32)),
    placed: usize,
    scene: &impl BlockObstacles,
    (projection, capped): (&Projection, bool),
) -> (u16, u64) {
    let taken = carried.unwrap_or_else(|| {
        view_symbol_mask(group.center, (width, height), scene, projection, capped)
    });
    let all_taken = every_place_is_taken_given(taken, group.center, width, height, scene);
    #[cfg(any(test, feature = "test-support"))]
    assert_eq!(
        all_taken,
        every_place_is_taken(group.center, (width, height), scene, (projection, capped)),
        "the places taken by a mask differ from the places taken"
    );
    let flag = if all_taken {
        // A count that would reach the bits above it is not kept, and the places are tested again.
        let count = u16::try_from(placed + 1).unwrap_or(u16::MAX);
        if count <= TAKEN_COUNT {
            count
        } else {
            0
        }
    } else {
        0
    };
    (flag, taken)
}

fn bounds_size(bounds: TextBounds) -> (i32, i32) {
    (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0)
}

/// The size of the box whose places a pass keeps from the last: the whole block's, or for a block
/// with an alert the least width and the least height of it and its forms. A smaller box is inside a
/// larger one at every place, so where this one has no place no form has.
pub fn searched_size(list: &DisplayList, group: &BlockGroup) -> Result<(i32, i32), String> {
    let mut least = bounds_size(group.original);
    if block_alerted(group) {
        for form in reduced_forms(list, group)? {
            if form.rows != 0 {
                let (width, height) = bounds_size(reduced_to(list, group, form)?.bounds);
                least = (least.0.min(width), least.1.min(height));
            }
        }
    }
    Ok(least)
}

/// The pass's leader line rows and whether they are made yet. The buffers are the grid's, kept from
/// frame to frame, so a pass that joins or parks a leader line allocates nothing. `pushed` holds
/// the lines an earlier pass of the frame drew for blocks that had none, which the traffic build's
/// record does not know: the next pass of the frame finds them there.
#[derive(Default)]
pub struct LeaderRows {
    pub rows: Vec<(u32, u32)>,
    pub pushed: Vec<(u32, u32)>,
    pub made: bool,
}

impl LeaderRows {
    /// The rows of a pass; those an earlier pass pushed are kept unless this is the first of the frame.
    pub fn from_spare(grid: &mut BlockGrid, first_of_frame: bool) -> Self {
        let mut pushed = std::mem::take(&mut grid.pushed_leaders);
        if first_of_frame {
            pushed.clear();
        }
        Self {
            rows: std::mem::take(&mut grid.spare_leaders),
            pushed,
            made: false,
        }
    }

    /// Hands the buffers back to the grid.
    pub fn keep(&mut self, grid: &mut BlockGrid) {
        grid.spare_leaders = std::mem::take(&mut self.rows);
        grid.pushed_leaders = std::mem::take(&mut self.pushed);
    }

    pub fn table(&mut self, pass: &BlockPass<'_>) -> &Vec<(u32, u32)> {
        if !self.made {
            fill_leader_rows(pass, &mut self.rows);
            for &(start, line) in &self.pushed {
                if let Err(at) = self.rows.binary_search_by_key(&start, |&(first, _)| first) {
                    self.rows.insert(at, (start, line));
                }
            }
            self.made = true;
        }
        &self.rows
    }

    /// Notes the line `line` drawn for the block whose first text row is `start`.
    pub fn push(&mut self, start: u32, line: usize) {
        let Ok(line) = u32::try_from(line) else {
            return;
        };
        self.pushed.push((start, line));
        if let Err(at) = self.rows.binary_search_by_key(&start, |&(first, _)| first) {
            self.rows.insert(at, (start, line));
        }
    }
}

/// The longest leader line, as the distance from a symbol's centre to the nearest point of its
/// block, pixels. Our own limit: no public STARS or ERAM document gives one. It is 160 px, sixteen
/// times the 10 px text height of a data block ([`oa_display::core::traffic::BLOCK_SIZE`]), eleven
/// row pitches: the second ring of places the declutter tries, so the diagonal places of that ring
/// and the outer ring (226 px and more) are out ([`place_in_reach`]). The search skips them, and
/// a block that fits nowhere within the cap, whole or shortened, is not placed unless it has alert
/// tags ([`block_alerted`]).
pub const MAX_LEADER_PX: i32 = 160;

/// Where the line of a block the declutter hid is parked: off the frame, where nothing is drawn.
pub const PARKED_LINE: (i32, i32) = (-16 * 16, -16 * 16);

/// Whether the place of a block `distance` px from the symbol in the direction `(dx, dy)` lies
/// within [`MAX_LEADER_PX`] of the symbol, measured to the nearest point of its box. That point is
/// `distance` px away along each axis the direction has, so the 160 px places are in reach only
/// straight out, and their diagonals (226 px) and the outer ring (320 px and more) are not.
pub fn place_in_reach(dx: i32, dy: i32, distance: i32) -> bool {
    oa_display::core::block_places::place_in_reach((dx, dy), distance)
}

/// Whether the target of `group` holds an alert, as the mark its block was built from said: not
/// read from the rows drawn, which in the off half of the flash do not show an unacknowledged tag.
pub fn block_alerted(group: &BlockGroup) -> bool {
    group.taken_by & ALERTED != 0
}

/// Whether a placed block differs from the one drawn: it is in another place, or it was shortened
/// and so keeps its place but loses rows, its box ending nearer the symbol.
pub fn block_changed(choice: &BlockChoice, chosen: TextBounds, drawn: TextBounds) -> bool {
    chosen != drawn || matches!(choice, BlockChoice::Shortened(_))
}

/// Takes the leader line of a block the declutter hid off the frame, so that no line leads to
/// nothing.
pub fn park_leader(
    list: &mut DisplayList,
    rows: &mut LeaderRows,
    pass: &BlockPass<'_>,
    group: &BlockGroup,
) {
    let rows = rows.table(pass);
    let Some(row) = rows
        .binary_search_by_key(&group.start, |&(start, _)| start)
        .ok()
        .and_then(|at| rows.get(at))
        .map(|&(_, line)| line as usize)
    else {
        return;
    };
    for (column, value) in [
        (&mut list.lines.x0, PARKED_LINE.0),
        (&mut list.lines.y0, PARKED_LINE.1),
        (&mut list.lines.x1, PARKED_LINE.0),
        (&mut list.lines.y1, PARKED_LINE.1),
    ] {
        if let Some(slot) = column.get_mut(row) {
            *slot = value;
        }
    }
}

/// How near a leader line's end is to its block's box without being moved, pixels.
pub const LEADER_END_REACH_PX: f64 = 8.0;

/// After a block moved or lost rows, or when its leader line does not end at it, runs its leader
/// line from the symbol to the block: it starts at the
/// leader's start distance from the symbol centre on the way to the nearest point of the block's
/// box and ends there. A block within that distance of its symbol needs no line, so the line is
/// drawn at that point with no length. A block the traffic build drew with no leader line (it sat on
/// its symbol) is given one when it moves away, unless an earlier pass of the frame already did.
pub fn reattach_leader(
    list: &mut DisplayList,
    rows: &mut LeaderRows,
    pass: &BlockPass<'_>,
    group: &BlockGroup,
    (moved, changed): (TextBounds, bool),
) {
    let (from, near) = leader_line_of(group.center, moved);
    // A block within the leader's start distance of its symbol needs no line.
    let has_length = from != near;
    let found = {
        let table = rows.table(pass);
        table
            .binary_search_by_key(&group.start, |&(start, _)| start)
            .ok()
            .and_then(|at| table.get(at))
            .map(|&(_, line)| line as usize)
    };
    let Some(row) = found else {
        if has_length && changed {
            if let Some(line) = join_unled_block(list, group, (from, near)) {
                rows.push(group.start, line);
            }
        }
        return;
    };
    // A block left where it was drawn keeps its leader line when that ends at it.
    if !changed {
        let end = list.lines.x1.get(row).zip(list.lines.y1.get(row));
        let gap = |p: i32, lo: i32, hi: i32| f64::from((lo * 16 - p).max(p - hi * 16).max(0));
        if end.is_some_and(|(&x, &y)| {
            oa_math::hypot(gap(x, moved.x0, moved.x1), gap(y, moved.y0, moved.y1)) / 16.0
                <= LEADER_END_REACH_PX
        }) {
            return;
        }
    }
    for (column, value) in [
        (&mut list.lines.x0, from.0),
        (&mut list.lines.y0, from.1),
        (&mut list.lines.x1, near.0),
        (&mut list.lines.y1, near.1),
    ] {
        if let Some(slot) = column.get_mut(row) {
            *slot = value;
        }
    }
}

/// Joins the leader line of each target drawn with its alert tags alone (the declutter places no
/// block for it, but the tag row sits above the place its leader line ends at) to that row.
pub fn join_tag_only_blocks(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    leaders: &mut LeaderRows,
) -> Result<(), String> {
    if pass.symbol_only.is_empty() {
        return Ok(());
    }
    for (index, &address) in pass.targets.addr.iter().enumerate() {
        if pass.symbol_only.binary_search(&address).is_err() {
            continue;
        }
        let (Some((start, rows)), Some(&lat), Some(&lon)) = (
            block_span(pass.spans, index),
            pass.targets.lat_e7.get(index),
            pass.targets.lon_e7.get(index),
        ) else {
            continue;
        };
        let end = start + rows;
        let Some(center) = project(pass.projection, lat, lon) else {
            continue;
        };
        if end > list.texts.x.len() {
            continue;
        }
        let bounds = block_bounds(list, start, end)?;
        let group = BlockGroup {
            address,
            start: u32::try_from(start).map_err(|_| "tag row start exceeds u32")?,
            end: u32::try_from(end).map_err(|_| "tag row end exceeds u32")?,
            center,
            original: bounds,
            original_lengths: [0; MAX_BLOCK_LINES],
            taken_by: 0,
        };
        reattach_leader(list, leaders, pass, &group, (bounds, false));
    }
    Ok(())
}

/// Draws the leader line `(from, to)` of a block that had none, and gives its row. No room in the
/// list leaves the block without one.
pub fn join_unled_block(
    list: &mut DisplayList,
    group: &BlockGroup,
    (from, to): ((i32, i32), (i32, i32)),
) -> Option<usize> {
    let ink = (group.start..group.end)
        .rev()
        .find_map(|row| list.texts.colour.get(row as usize).copied())?;
    let row = list.lines.x0.len();
    // Only a list with no room for the line refuses it, and the block then stays as it was.
    oa_display::list::push_line(list, from, to, ink, oa_display::core::traffic::LAYER_LEADER)
        .ok()?;
    Some(row)
}

/// The number (`ring * 8 + direction`) of the place a block of the size of `chosen` has about
/// `center`, or 255 when it is in none (a block of another size, which has no remembered place).
pub fn place_number(center: (i32, i32), chosen: TextBounds) -> u8 {
    let (width, height) = (chosen.x1 - chosen.x0, chosen.y1 - chosen.y0);
    (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
        .find(|&bit| place_candidate(center, width, height, bit) == chosen)
        .and_then(|bit| u8::try_from(bit).ok())
        .unwrap_or(u8::MAX)
}

/// The obstacles of a pass listed in the grid: warning text and the footer stamp, the symbols and
/// the map names. Returns them, the symbol boxes, and whether the symbols are those of
/// the last pass.
#[allow(clippy::type_complexity)]
pub fn list_block_obstacles(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    groups: &[BlockGroup],
    grid: &mut BlockGrid,
) -> Result<
    (
        Vec<TextBounds>,
        Vec<(usize, TextBounds)>,
        Vec<TextBounds>,
        bool,
    ),
    String,
> {
    let projection = pass.projection;
    let start = pass.obstacle_start.unwrap_or(0);
    let mut priority = collect_priority_text_bounds(list, start, pass.keep_out)?;
    priority.extend(footer_stamp_bounds(list, projection, start)?);
    for row in pass.obstacle_rects.clone() {
        if let Some(bounds) = rect_row_bounds(list, row) {
            priority.push(bounds);
        }
    }
    let map_rows = take_map_rows(list, grid)?;
    let mut symbol_boxes = std::mem::take(&mut grid.spare_symbols);
    symbol_boxes.clear();
    symbol_boxes.extend(groups.iter().map(|group| symbol_bounds(group.center)));
    grid.begin_keeping_symbols(projection.width, projection.height)?;
    for (id, &bounds) in priority.iter().enumerate() {
        grid.insert(BLOCK_KIND_PRIORITY, id, bounds)?;
    }
    let symbols_kept = grid.list_symbols(&symbol_boxes, projection.top_inset)?;
    for (id, &(_, bounds)) in map_rows.iter().enumerate() {
        grid.insert(BLOCK_KIND_LABEL, id, bounds)?;
    }
    Ok((priority, map_rows, symbol_boxes, symbols_kept))
}

/// A block no place was found for: nothing of it is drawn, and a block that held a tag or an alert
/// leaves it on the symbol as a dashed outline, which takes no more room than the symbol.
pub fn leave_block_unplaced(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    group: &BlockGroup,
    (counts, leaders): (&mut BlockCounts, &mut LeaderRows),
) -> Result<(), String> {
    if tag_row(list, group)?.is_some() || block_alerted(group) {
        counts.unplaced_marks.push(group.center);
    }
    hide_block_rows_from(list, group, 0)?;
    park_leader(list, leaders, pass, group);
    counts.not_placed = counts
        .not_placed
        .checked_add(1)
        .ok_or("unplaced data block count overflow")?;
    Ok(())
}

/// Lists the leader line of the block `id` just placed in the grid, and returns it.
pub fn list_leader_line(
    grid: &mut BlockGrid,
    id: usize,
    center: (i32, i32),
    bounds: TextBounds,
) -> LeaderLine {
    let line = leader_line_of(center, bounds);
    if line.0 != line.1 {
        // A line too long for the budget is left unlisted: a later block may then cross it, which
        // only the count of crossings notices.
        let _ = grid.insert(BLOCK_KIND_LEADER, id, line_query(line));
    }
    line
}

/// The pass's block groups into `groups`: collected from the list when none are cached, else the
/// cached ones with their bounds read again.
fn load_block_groups(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    cached_groups: &[BlockGroup],
    grid: &mut BlockGrid,
) -> Result<Vec<BlockGroup>, String> {
    let mut groups = std::mem::take(&mut grid.spare_groups);
    if cached_groups.is_empty() {
        let targets = (pass.targets, pass.symbol_only, pass.spans);
        collect_block_groups_into(list, pass.projection, targets, &mut groups)?;
    } else {
        refresh_block_groups(list, cached_groups, &mut groups)?;
    }
    Ok(groups)
}

/// Draws a placed block at `chosen`, whole or in the form it was shortened to, and counts a shortened
/// one: its box as drawn, and whether [`apply_reduced`] edited a row.
fn draw_placed_block(
    list: &mut DisplayList,
    group: &BlockGroup,
    choice: &BlockChoice,
    (chosen, counts): (TextBounds, &mut BlockCounts),
) -> Result<(TextBounds, bool), String> {
    move_block_rows(list, group, chosen)?;
    let BlockChoice::Shortened(reduced) = choice else {
        let (start, end) = block_group_text_span(group)?;
        return Ok((block_bounds(list, start, end)?, false));
    };
    let edited = apply_reduced(list, group, *reduced)?;
    counts.decluttered = counts
        .decluttered
        .checked_add(1)
        .ok_or("shortened data block count overflow")?;
    Ok((chosen, edited))
}

pub fn declutter_blocks(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    cached_groups: &mut Vec<BlockGroup>,
    counts: &mut BlockCounts,
    grid: &mut BlockGrid,
) -> Result<usize, String> {
    let projection = pass.projection;
    let mut groups = load_block_groups(list, pass, cached_groups, grid)?;
    #[cfg(any(test, feature = "test-support"))]
    let symbols: Vec<_> = groups.iter().map(|group| group.center).collect();
    let (priority_obstacles, mut map_rows, symbol_boxes, symbols_kept) =
        list_block_obstacles(list, pass, &groups, grid)?;
    // The blocks the last pass placed, and how many of them the blocks placed so far repeat in
    // order; taken apart so that this pass's list is the next one's.
    let mut placed = std::mem::take(&mut grid.spare_placed);
    placed.clear();
    placed.reserve(groups.len());
    let mut agree = 0usize;
    // The leader line of each block placed so far, by the same index, and the places the blocks had
    // in the last pass and have in this one.
    let mut placed_leaders = std::mem::take(&mut grid.leaders);
    placed_leaders.clear();
    placed_leaders.reserve(groups.len());
    let last_places = std::mem::take(&mut grid.prev_places);
    let mut new_places = std::mem::take(&mut grid.spare_places);
    new_places.clear();
    new_places.reserve(groups.len());
    let pass_clock = stage_clock::clock();
    let mut pass_counts = stage_clock::PassCounts::default();
    let mut masks = std::mem::take(&mut grid.spare_masks);
    masks.clear();
    masks.reserve(groups.len());
    let mut updated_groups = grid.take_updated_groups(groups.len());
    let mut yielded = 0usize;
    let mut leaders = LeaderRows::from_spare(grid, cached_groups.is_empty());
    begin_counts(counts, grid);
    #[cfg(any(test, feature = "test-support"))]
    let mut grid_dead_reused = 0usize;
    for (index, group) in groups.drain(..).enumerate() {
        grid.tabulate_symbols(index, &symbol_boxes, projection.top_inset)?;
        let taken_by;
        let choice = {
            let scene = GridScene {
                probes: std::cell::Cell::new([0; 3]),
                grid,
                priority: &priority_obstacles,
                placed: &placed,
                leaders: &placed_leaders,
                places: &last_places,
                symbols: &symbol_boxes,
                labels: &map_rows,
                #[cfg(any(test, feature = "test-support"))]
                centers: &symbols,
            };
            // Whether every place of the block is taken: kept from the last pass while its
            // symbols and view are these (the table was kept) and the blocks that took the
            // places are placed again, which is when this pass's first `taken_by - 1` placed
            // blocks are the last pass's; worked out afresh otherwise.
            let kept_for = usize::from(group.taken_by & TAKEN_COUNT).checked_sub(1);
            if let Some(m) = kept_for {
                pass_counts.flagged_before += 1;
                pass_counts.flag_lost_to_placed += u32::from(symbols_kept && agree < m);
            }
            let capped = !block_alerted(&group);
            let size = searched_size(list, &group)?;
            let carried = carried_place_mask(
                grid,
                symbols_kept,
                index,
                (&group, size),
                &scene,
                (projection, capped),
            );
            let (dead, flag, taken_places) = if symbols_kept && kept_for.is_some_and(|m| agree >= m)
            {
                #[cfg(any(test, feature = "test-support"))]
                {
                    grid_dead_reused += usize::from(!scene.grid.no_dead_skip);
                }
                pass_counts.skipped_by_kept_flag += 1;
                (true, group.taken_by & TAKEN_COUNT, carried)
            } else {
                let taken_clock = stage_clock::clock();
                let (flag, taken) = fresh_taken_flag(
                    carried,
                    (&group, size),
                    placed.len(),
                    &scene,
                    (projection, capped),
                );
                pass_counts.taken_ns += stage_clock::since_ns(taken_clock);
                pass_counts.taken_afresh += u32::from(flag != 0);
                (flag != 0, flag, Some(taken))
            };
            masks.push(PlaceMask::of(taken_places, size));
            #[cfg(any(test, feature = "test-support"))]
            let dead = dead && !scene.grid.no_dead_skip;
            taken_by = flag;
            let choose_clock = stage_clock::clock();
            let chosen = choose_block(&group, list, projection, &scene, dead, taken_places)?;
            pass_counts.choose_ns += stage_clock::since_ns(choose_clock);
            pass_counts.add_probes(scene.probes.get());
            chosen
        };
        let mut edited = false;
        let updated = match choice {
            BlockChoice::Whole(chosen) | BlockChoice::Shortened(Reduced { bounds: chosen, .. }) => {
                let (bounds, redrawn) = draw_placed_block(list, &group, &choice, (chosen, counts))?;
                edited = redrawn;
                let moved = block_changed(&choice, chosen, group.original);
                reattach_leader(list, &mut leaders, pass, &group, (bounds, moved));
                yielded = yielded
                    .checked_add(yield_map_labels_in_bounds(
                        list,
                        &mut map_rows,
                        std::slice::from_ref(&bounds),
                    )?)
                    .ok_or("map label yield count overflow")?;
                grid.insert(BLOCK_KIND_PLACED, placed.len(), bounds)?;
                placed_leaders.push(list_leader_line(grid, placed.len(), group.center, bounds));
                new_places.push((group.address, place_number(group.center, chosen)));
                placed.push(bounds);
                if agree + 1 == placed.len() && grid.prev_placed.get(agree) == Some(&bounds) {
                    agree += 1;
                }
                bounds
            }
            BlockChoice::NotPlaced => {
                // Nothing of the block is drawn; a block that held a tag or an alert leaves it on the
                // symbol as a dashed outline, which takes no more room than the symbol.
                leave_block_unplaced(list, pass, &group, (counts, &mut leaders))?;
                group.original
            }
        };
        updated_groups.push(BlockGroup {
            original: updated,
            taken_by: taken_by | (group.taken_by & ALERTED) | if edited { EDITED } else { 0 },
            ..group
        });
    }
    join_tag_only_blocks(list, pass, &mut leaders)?;
    leaders.keep(grid);
    new_places.sort_unstable_by_key(|&(address, _)| address);
    grid.spare_places = last_places;
    grid.prev_places = new_places;
    grid.leaders = placed_leaders;
    grid.spare_map_rows = map_rows;
    grid.spare_symbols = symbol_boxes;
    let updated_groups_len = updated_groups.len();
    grid.keep_groups(groups, std::mem::replace(cached_groups, updated_groups));
    grid.spare_placed = std::mem::replace(&mut grid.prev_placed, placed);
    grid.spare_masks = std::mem::replace(&mut grid.prev_masks, masks);
    pass_counts.groups = u32::try_from(updated_groups_len).unwrap_or(u32::MAX);
    pass_counts.pass_ns = stage_clock::since_ns(pass_clock);
    stage_clock::count_pass(pass_counts);
    #[cfg(any(test, feature = "test-support"))]
    {
        grid.dead_skipped += grid_dead_reused;
    }
    Ok(yielded)
}

/// Draws the `SURVEILLANCE LOST` notice, the word with its step line directly under it, centred in
/// the scope, or, when the rows of an alert list, the coast list or the status area (`furniture`,
/// the text rows those two took) stand where either line would be drawn, the whole unit below the
/// lowest of those rows, and again below any row it then reaches. A row is covered when the ink of
/// the row and of a line overlap, the ink being the padded bounds less their 2 px margin; the padded
/// bounds may touch or overlap where the ink does not. The rows never move. Where the frame has no
/// room below them the notice stays centred, over the rows: it's never left out and the frame is
/// never refused for it (`furniture_fits` keeps the room).
pub fn append_lost_notice(
    list: &mut DisplayList,
    proj: &oa_display::core::project::Projection,
    sizes: &TextSizes,
    furniture: (usize, usize),
) -> Result<(), String> {
    use oa_display::core::safety::{
        SURVEILLANCE_LOST_STEP, SURVEILLANCE_LOST_STEP_GAP_PX, SURVEILLANCE_LOST_TEXT,
    };
    let size = sizes.surveillance_lost;
    let inset = i32::try_from(proj.top_inset).map_err(|_| "scope inset")?;
    let width = i32::try_from(proj.width).map_err(|_| "scope width")?;
    let centred_top =
        (inset + i32::try_from(proj.height).map_err(|_| "scope height")?) / 2 - i32::from(size) / 2;
    // The padded bounds of the word and of its step line when the word's top is at `top`.
    let unit_at = |top: i32| {
        let line = |at: i32, size: u8, chars: usize| {
            font::text_block_bounds_px(
                (width / 2 * 16, at * 16),
                size,
                oa_display::core::list::ALIGN_CENTRE,
                chars,
                1,
                u32::from(size) + 2,
            )
        };
        [
            line(top, size, SURVEILLANCE_LOST_TEXT.len()),
            line(
                top + i32::from(size) + SURVEILLANCE_LOST_STEP_GAP_PX,
                sizes.banner,
                SURVEILLANCE_LOST_STEP.len(),
            ),
        ]
    };
    let list_pitch = alert_list_pitch(sizes.alert_list)?;
    let first_row_y = (alert_list_band_top(proj, sizes)? + CA_LIST_MARGIN_PX) * 16;
    // The padded bounds of every row the unit must keep clear of.
    let mut rows = Vec::new();
    for row in 0..list.texts.x.len() {
        if text_at(list, row).is_empty() {
            continue;
        }
        let (Some(&x), Some(&y), Some(&row_size), Some(&layer)) = (
            list.texts.x.get(row),
            list.texts.y.get(row),
            list.texts.size.get(row),
            list.texts.layer.get(row),
        ) else {
            continue;
        };
        // The rows of the two alert lists: their size and layer, at their own columns and on
        // their rows' pitch; and the rows of the coast list and the status area.
        let on_list = row_size == sizes.alert_list
            && layer == CA_LABEL_LAYER
            && (x == CA_LIST_MARGIN_PX * 16 || x == (width - CA_LIST_MARGIN_PX) * 16)
            && (y - first_row_y) % (list_pitch * 16) == 0;
        if on_list || (furniture.0..furniture.1).contains(&row) {
            rows.push(text_row_bounds(list, row)?);
        }
    }
    // Moves down below the lowest covered row until nothing is covered. A move only goes down, by
    // at least a pixel, so it ends; the bound is the rows' own count.
    let mut clear_top: Option<i32> = None;
    let mut top = centred_top;
    for _ in 0..=rows.len() {
        let below = rows
            .iter()
            .filter(|b| {
                unit_at(top).iter().any(|notice| {
                    b.x0 + 2 < notice.x1 - 2
                        && notice.x0 + 2 < b.x1 - 2
                        && b.y0 + 2 < notice.y1 - 2
                        && notice.y0 + 2 < b.y1 - 2
                })
            })
            .map(|b| b.y1 + 2)
            .max();
        // The unit's padded bounds start 2 px above its anchor.
        match below {
            Some(t) if t > top => {
                clear_top = Some(t);
                top = t;
            }
            _ => break,
        }
    }
    oa_display::core::safety::build_surveillance_lost_clear_of(list, proj, sizes, clear_top)
        .map_err(err)
}

pub fn truncate_to_overlay_base(list: &mut DisplayList, base: OverlayBase) {
    list.lines.x0.truncate(base.lines);
    list.lines.y0.truncate(base.lines);
    list.lines.x1.truncate(base.lines);
    list.lines.y1.truncate(base.lines);
    list.lines.colour.truncate(base.lines);
    list.lines.layer.truncate(base.lines);
    list.lines.width.truncate(base.lines);
    list.rects.x0.truncate(base.rects);
    list.rects.y0.truncate(base.rects);
    list.rects.x1.truncate(base.rects);
    list.rects.y1.truncate(base.rects);
    list.rects.colour.truncate(base.rects);
    list.rects.layer.truncate(base.rects);
    list.circles.x.truncate(base.circles);
    list.circles.y.truncate(base.circles);
    list.circles.r.truncate(base.circles);
    list.circles.colour.truncate(base.circles);
    list.circles.layer.truncate(base.circles);
    list.polylines.start.truncate(base.polylines);
    list.polylines.len.truncate(base.polylines);
    list.polylines.colour.truncate(base.polylines);
    list.polylines.layer.truncate(base.polylines);
    list.polylines.width.truncate(base.polylines);
    list.poly_x.truncate(base.poly_vertices);
    list.poly_y.truncate(base.poly_vertices);
    list.texts.x.truncate(base.texts);
    list.texts.y.truncate(base.texts);
    list.texts.size.truncate(base.texts);
    list.texts.align.truncate(base.texts);
    list.texts.colour.truncate(base.texts);
    list.texts.layer.truncate(base.texts);
    list.texts.start.truncate(base.texts);
    list.texts.len.truncate(base.texts);
    list.text.truncate(base.bytes);
    list.layers_used = base.layers;
}

pub fn capture_overlay_base(list: &DisplayList) -> Result<OverlayBase, String> {
    if !display_list_columns_consistent(list) {
        return Err("completed display list has inconsistent primitive columns".into());
    }
    Ok(OverlayBase {
        lines: list.lines.x0.len(),
        rects: list.rects.x0.len(),
        circles: list.circles.x.len(),
        polylines: list.polylines.start.len(),
        poly_vertices: list.poly_x.len(),
        texts: list.texts.x.len(),
        bytes: list.text.len(),
        layers: list.layers_used,
    })
}

pub fn overlay_base_valid(list: &DisplayList, base: OverlayBase) -> bool {
    display_list_columns_consistent(list)
        && base.lines <= list.lines.x0.len()
        && base.rects <= list.rects.x0.len()
        && base.circles <= list.circles.x.len()
        && base.polylines <= list.polylines.start.len()
        && base.poly_vertices <= list.poly_x.len()
        && base.texts <= list.texts.x.len()
        && base.bytes <= list.text.len()
        && list.text.is_char_boundary(base.bytes)
}

pub fn display_list_columns_consistent(list: &DisplayList) -> bool {
    pub fn equal(values: &[usize]) -> bool {
        values
            .first()
            .is_some_and(|expected| values.iter().all(|value| value == expected))
    }
    equal(&[
        list.lines.x0.len(),
        list.lines.y0.len(),
        list.lines.x1.len(),
        list.lines.y1.len(),
        list.lines.colour.len(),
        list.lines.layer.len(),
        list.lines.width.len(),
    ]) && equal(&[
        list.rects.x0.len(),
        list.rects.y0.len(),
        list.rects.x1.len(),
        list.rects.y1.len(),
        list.rects.colour.len(),
        list.rects.layer.len(),
    ]) && equal(&[
        list.circles.x.len(),
        list.circles.y.len(),
        list.circles.r.len(),
        list.circles.colour.len(),
        list.circles.layer.len(),
    ]) && equal(&[
        list.polylines.start.len(),
        list.polylines.len.len(),
        list.polylines.colour.len(),
        list.polylines.layer.len(),
        list.polylines.width.len(),
    ]) && list.poly_x.len() == list.poly_y.len()
        && equal(&[
            list.texts.x.len(),
            list.texts.y.len(),
            list.texts.size.len(),
            list.texts.align.len(),
            list.texts.start.len(),
            list.texts.len.len(),
            list.texts.colour.len(),
            list.texts.layer.len(),
        ])
}

fn between(value: i32, a: i32, b: i32) -> bool {
    value >= a.min(b) && value <= a.max(b)
}

/// Whether the leader line `line` (1/16 pixel) passes through the block `bounds`.
fn line_crosses_block(line: LeaderLine, bounds: TextBounds) -> bool {
    oa_display::core::block_places::segment_crosses_box(
        line,
        [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
    )
}

/// The leader line row of each block of the pass, by the block's first text row, in that order;
/// from what the traffic build recorded, made when the first block of the pass is joined.
fn fill_leader_rows(pass: &BlockPass<'_>, rows: &mut Vec<(u32, u32)>) {
    rows.clear();
    rows.reserve(pass.targets.addr.len());
    for index in 0..pass.targets.addr.len() {
        if let (Some((start, _)), Some(line)) = (
            block_span(pass.spans, index),
            oa_display::core::traffic::block_leader(pass.spans, index),
        ) {
            if let (Ok(start), Ok(line)) = (u32::try_from(start), u32::try_from(line)) {
                rows.push((start, line));
            }
        }
    }
    if !rows
        .windows(2)
        .all(|pair| matches!(pair, [a, b] if a.0 < b.0))
    {
        rows.sort_unstable_by_key(|&(start, _)| start);
    }
}
