//! How a display builds the scope it draws on (row w2-73, step 7): the replay of the scope with
//! its lists reserved for the rows a frame can hold, the strip's plan, the furniture's place, the
//! traffic style a viewing profile needs and the display's tables. The session builds its own scope
//! with these and the reference display on its own builds the same, from [`ScopeProfile`], a plain
//! description with no engine type in it.

use crate::declutter::{
    alert_list_pitch, err, furniture_fits, regional_status_plan_for, FurnitureLayout,
    CA_DASHED_CONNECTORS, CA_DASHES_PER_CONNECTOR, CA_LIST_MARGIN_PX, CA_LIST_ROWS, MSAW_LIST_ROWS,
};
use crate::emergency_list::{EMERGENCY_ROW_BYTES, EMERGENCY_TEXT_ROWS};
use crate::scope::DisplayScratch;
use oa_airspace::core::model::Model;
use oa_display::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_display::core::traffic::{TrafficStyle, DEFAULT_STYLE};
use oa_scope_core::frame::{replay_new_with_top_inset, Replay, ReplayConfig};
use oa_scope_core::rows::DEFAULT_CONVERT;

/// Characters reserved on the strip for the controls notice (the text is at most 40).
pub const NOTICE_MAX_CHARS: usize = 40;
/// The words of a weather layer the display could not draw (a failure of its own list): the rest of
/// the picture is drawn, and this is said in the weather's own row (OA-DSP-191).
pub const WX_DRAW_FAILED: &str = "WX DRAWING FAILED; REPORT TO TECHNICIAN";

/// What the scope is built from, as plain values: the frame, the layers, the position and the
/// viewing profile. The session's own profile has more in it (the tracker's, the conflict alert's);
/// these are the ones the drawing reads.
#[derive(Clone, Copy, Debug)]
pub struct ScopeProfile {
    pub max_tracks: usize,
    pub max_open_alerts: usize,
    pub render_scope: bool,
    pub frame_width: u32,
    pub frame_height: u32,
    pub map_layers: oa_display::core::scene::Layers,
    pub ifr_airports_only: bool,
    pub fixes_to_view_range: bool,
    pub scope_unit: Option<[u8; 8]>,
    pub furniture: bool,
    pub pitch_um: Option<u16>,
    pub distance_mm: Option<u16>,
    /// Weather rectangles the scope's list has room for; 0 draws no weather and reserves nothing
    /// (OA-DSP-192).
    pub weather_cells: usize,
}

/// Where the scope looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScopeView {
    pub centre_lat_e7: i32,
    pub centre_lon_e7: i32,
    pub range_nm: f64,
}

/// Base allowance for mode, maximum console text, and two safety summaries; the shared status
/// plan adds the data-block omission row's exact maximum bytes at admission.
pub const STATUS_AUX_TEXT_BYTES: usize = 256;

/// Bytes of the sound marks the strip carries for the events that sound (`SND` and a mark for each
/// event, up to what the row holds): one text row.
pub const AURAL_NOTICE_BYTES: usize = 64;

/// Bytes of a CA label: `CA`, `CA!` or `CA!!`. Who the pair is, and doubt about it, are in the CA list and the
/// connector (dashed for doubt), because a label with two identities cannot be kept clear of the
/// other text of a dense scope.
pub const CA_LABEL_BYTES: usize = 4;

/// Bytes of the list heading (`CA 65535 MCI 65535 (+65535 NOT LISTED, 65535 YOURS)` is 51) and of one row (the
/// grade word of four characters and a space, two eight-character identities, `/`, `?` and
/// ` NO POSITION`).
pub const CA_LIST_HEADING_BYTES: usize = 52;

pub const CA_LIST_ROW_BYTES: usize = 38;

/// Bytes of the note `CA DOUBT NOT DASHED 4294967295` under the CA heading.
pub const CA_DOUBT_NOTE_BYTES: usize = 32;

/// Bytes of the MSAW heading and of one row: an identity of at most eight characters, ` WARNING`
/// (or ` CAUTION`, ` LOST`), `?` and ` NO POSITION`.
pub const MSAW_LIST_HEADING_BYTES: usize = 52;

pub const MSAW_LIST_ROW_BYTES: usize = 32;

/// Bytes of the `SURVEILLANCE LOST` notice drawn over the scope.
pub const SURVEILLANCE_LOST_BYTES: usize = 24;

/// Text rows the data-age line, the lost-surveillance notice and the CA list add to the status
/// reservation, and their bytes.
pub const NOTE_TEXT_ROWS: usize =
    1 + 1 + 1 + 1 + CA_LIST_ROWS + 1 + MSAW_LIST_ROWS + 1 + EMERGENCY_TEXT_ROWS;

pub const NOTE_TEXT_BYTES: usize = oa_display::core::safety::DATA_AGE_TEXT_BYTES
    + SURVEILLANCE_LOST_BYTES
    + CA_LIST_HEADING_BYTES
    + CA_DOUBT_NOTE_BYTES
    + CA_LIST_ROWS * CA_LIST_ROW_BYTES
    + MSAW_LIST_HEADING_BYTES
    + MSAW_LIST_ROWS * MSAW_LIST_ROW_BYTES
    + AURAL_NOTICE_BYTES
    + EMERGENCY_TEXT_ROWS * EMERGENCY_ROW_BYTES;

/// Lines of one first-report symbol: the two strokes of the plus.
pub const FIRST_REPORT_LINES: usize = 2;

pub fn regional_status_plan() -> Result<oa_display::core::status_strip::RegionalStatusPlan, String>
{
    oa_display::core::status_strip::regional_status_plan().map_err(err)
}

pub fn status_aux_text_rows() -> Result<usize, String> {
    let mode = "W".repeat(64);
    let console = "W".repeat(128);
    let operator =
        oa_display::status_strip::regional_operator_rows(&mode, &console).map_err(err)?;
    let plan = regional_status_plan()?;
    let safety_rows = (0..8)
        .take_while(|index| {
            plan.row(oa_display::status_strip::StatusStripRow::Safety(*index))
                .is_some()
        })
        .count();
    1usize
        .checked_add(operator.console_count)
        .and_then(|rows| rows.checked_add(safety_rows))
        .and_then(|rows| rows.checked_add(1))
        // The track-loss notice row.
        .and_then(|rows| rows.checked_add(1))
        // The alert-control notice, on the mode row.
        .and_then(|rows| rows.checked_add(1))
        .and_then(|rows| rows.checked_add(NOTE_TEXT_ROWS))
        .ok_or_else(|| "operator status rows overflow".into())
}

pub fn status_aux_text_bytes() -> Result<usize, String> {
    let plan = regional_status_plan()?;
    let notice = plan
        .row(oa_display::core::status_strip::StatusStripRow::DataBlockOmitted)
        .ok_or("data-block notice row is unavailable")?;
    let loss = plan
        .row(oa_display::core::status_strip::StatusStripRow::TrackLoss)
        .ok_or("track-loss notice row is unavailable")?;
    STATUS_AUX_TEXT_BYTES
        .checked_add(notice.max_chars())
        .and_then(|bytes| bytes.checked_add(loss.max_chars()))
        .and_then(|bytes| bytes.checked_add(NOTICE_MAX_CHARS))
        .and_then(|bytes| bytes.checked_add(NOTE_TEXT_BYTES))
        .ok_or_else(|| "operator status text reservation overflow".into())
}

pub fn alert_family_text_reservation() -> Result<(usize, usize), String> {
    use oa_display::core::alert_markers::{alert_render_budget, AlertRenderKind};

    let msaw = alert_render_budget(AlertRenderKind::Msaw, 0).map_err(err)?;
    let final_monitor =
        alert_render_budget(AlertRenderKind::FinalMonitor { degraded: true }, 0).map_err(err)?;
    let rows = msaw
        .texts
        .checked_add(final_monitor.texts)
        .ok_or("alert family text-row reservation overflow")?;
    let bytes = msaw
        .text_bytes
        .checked_add(final_monitor.text_bytes)
        .ok_or("alert family text-byte reservation overflow")?;
    Ok((rows, bytes))
}

/// The traffic style of a session: the unknown-ownership mark where ownership is configured, and
/// the block size a viewing profile needs. Refused by name when the profile or brightness is bad.
pub fn traffic_style_for(profile: ScopeProfile) -> Result<TrafficStyle, String> {
    let base = TrafficStyle {
        unknown_mark: profile.scope_unit.is_some(),
        ..DEFAULT_STYLE
    };
    match (profile.pitch_um, profile.distance_mm) {
        (None, None) => Ok(base),
        (Some(pitch), Some(distance)) => {
            let viewing = oa_display::core::profile::profile_new(pitch, distance)
                .map_err(|e| format!("viewing profile refused: {e:?}"))?;
            oa_display::core::profile::block_style(&viewing, base)
                .map_err(|e| format!("viewing profile refused: {e:?}"))
        }
        _ => Err("viewing profile needs both pitch_um and distance_mm".into()),
    }
}

/// The lines the scope's list holds beyond the map and traffic: the selected conflict connector, the
/// plus of every first report, one connector for each open alert, the dashes of the dashed ones and
/// the rings of the alert markers.
pub const fn interaction_lines(profile: &ScopeProfile) -> usize {
    1 + profile.max_tracks * FIRST_REPORT_LINES
        + profile.max_open_alerts
        + CA_DASHED_CONNECTORS * CA_DASHES_PER_CONNECTOR
        + oa_display::core::alert_markers::MAX_ALERT_MARKERS
            * oa_display::core::alert_markers::ALERT_LINES_PER_MARKER
}

/// Pixels between the reserved area of an alert list and the furniture below it. The rows' padded
/// bounds already clear each other by 2 px, and the operator frame (1200 by 604) has no pixel to spare.
pub const FURNITURE_GAP_PX: i32 = 4;

/// The pitch the furniture layout stands on if the alert list's pitch cannot be had: `i32::MAX / 64`
/// (33_554_431), written out so the layout's sums stay inside `i32`. `pitch_px` cannot fail for a
/// `u8` size, so this is a bound, not a value any input reaches.
pub const PITCH_FALLBACK_PX: i32 = 33_554_431;

pub fn furniture_layout(top_inset_px: u32) -> FurnitureLayout {
    furniture_layout_with(top_inset_px, &TEXT_SIZES_TODAY)
}

/// [`furniture_layout`] with the alert lists at `sizes.alert_list`: their pitch follows the size,
/// so the coast list and the status area stand lower by what the lists grow.
pub fn furniture_layout_with(top_inset_px: u32, sizes: &TextSizes) -> FurnitureLayout {
    use oa_display::core::{coast_list as coast, status_area as status};
    let top = i32::try_from(top_inset_px).unwrap_or(i32::MAX);
    let pitch = alert_list_pitch(sizes.alert_list).unwrap_or(PITCH_FALLBACK_PX);
    let list_rows = |rows: usize| {
        i32::try_from(rows)
            .unwrap_or(i32::MAX / 64)
            .saturating_mul(pitch)
    };
    // The MSAW list: heading and its rows. The CA list: heading, its doubt note and its rows.
    let msaw_end = top + CA_LIST_MARGIN_PX + list_rows(1 + MSAW_LIST_ROWS);
    let ca_end = top + CA_LIST_MARGIN_PX + list_rows(1 + 1 + CA_LIST_ROWS);
    let coast_top_px = msaw_end + FURNITURE_GAP_PX;
    let status_top_px = ca_end + FURNITURE_GAP_PX;
    let coast_pitch = coast::coast_list_pitch_px(sizes.coast_list)
        .and_then(|p| i32::try_from(p).ok())
        .unwrap_or(i32::MAX / 64);
    let coast_end = coast_top_px.saturating_add(
        i32::try_from(coast::COAST_LIST_MAX_DRAWN_ROWS)
            .unwrap_or(i32::MAX / 64)
            .saturating_mul(coast_pitch),
    );
    let status_end = status_top_px
        + i32::try_from(status::STATUS_ROWS).unwrap_or(i32::MAX) * status::STATUS_AREA_PITCH_PX;
    FurnitureLayout {
        coast_top_px,
        status_top_px,
        coast_bottom_px: coast_end,
        status_bottom_px: status_end,
        coast_chars: coast::COAST_LIST_MAX_CHARS,
        coast_size: sizes.coast_list,
        status_chars: status::STATUS_AREA_MAX_CHARS,
        lost_unit_px: oa_display::core::safety::surveillance_lost_unit_height_px(sizes),
    }
}

/// The radar rectangle is at least this tall, pixels, for the alert lists to be given a band of
/// their own: the height it has at 1200 x 604 today. A frame that would leave less keeps the lists
/// drawn over the radar picture as they were (OA-DSP-129).
pub const ALERT_BAND_MIN_RADAR_PX: u32 = 320;

/// The band under the status strip that holds the two alert lists: their margin, the rows of the
/// longer list (the conflict list's heading, doubt note and eight rows) at the pitch of `size`, and
/// the gap the furniture stands below them.
pub fn alert_list_band_px(sizes: &TextSizes) -> Result<u32, String> {
    let pitch = alert_list_pitch(sizes.alert_list)?;
    let rows = i32::try_from(1 + 1 + CA_LIST_ROWS).map_err(|_| "alert list band rows")?;
    let band = CA_LIST_MARGIN_PX
        .checked_add(pitch.checked_mul(rows).ok_or("alert list band overflows")?)
        .and_then(|b| b.checked_add(FURNITURE_GAP_PX))
        .ok_or("alert list band overflows")?;
    u32::try_from(band).map_err(|_| "alert list band overflows".to_owned())
}

/// The scope's top inset for a frame `frame_height` tall: the status plan's, and when the radar
/// rectangle under the band would still be [`ALERT_BAND_MIN_RADAR_PX`] tall, the band of the
/// alert lists as well. The band is reserved whether or not a list has rows, so the radar picture
/// does not jump when an alert opens; no list row then stands on traffic and no traffic stands
/// under a list row.
pub fn scope_top_inset_px(sizes: &TextSizes, frame_height: u32) -> Result<u32, String> {
    let status = regional_status_plan_for(sizes)?.top_inset_px();
    let with_band = status
        .checked_add(alert_list_band_px(sizes)?)
        .ok_or("alert list band overflows")?;
    Ok(
        if frame_height.saturating_sub(with_band) >= ALERT_BAND_MIN_RADAR_PX {
            with_band
        } else {
            status
        },
    )
}

pub fn new_regional_scope(
    model: Model,
    cfg: ScopeView,
    profile: ScopeProfile,
) -> Result<Replay, String> {
    let status_plan = regional_status_plan()?;
    let mut scope = replay_new_with_top_inset(
        model,
        &ReplayConfig {
            centre_lat_e7: cfg.centre_lat_e7,
            centre_lon_e7: cfg.centre_lon_e7,
            range_nm: cfg.range_nm,
            width: profile.frame_width,
            height: profile.frame_height,
            max_targets: profile.max_tracks,
            // A block with no ownership entry means "unknown" only when ownership is configured,
            // that is, when the scope is a named position (OA-DSP-104).
            style: traffic_style_for(profile)?,
            convert: DEFAULT_CONVERT,
        },
        scope_top_inset_px(&TEXT_SIZES_TODAY, profile.frame_height)?,
    )
    .map_err(err)?;
    scope.view.layers = profile.map_layers;
    if profile.ifr_airports_only {
        scope.view.non_ifr_airport_max_nm = 0.0;
        scope.view.runway_max_nm = 0.0;
    }
    if profile.fixes_to_view_range {
        scope.view.fix_max_nm = scope.view.proj.range_nm;
    }
    if !profile.render_scope {
        // The analysis-only profile never draws (`render_or_project` returns before the scope is
        // touched), so its display list holds nothing; the map and traffic reservation of the
        // replay (about 29 MiB at 12,288 tracks) is not made.
        scope.list = oa_display::list::list_new(oa_display::list::ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        })
        .map_err(err)?;
        oa_scope_core::frame::replay_release_static_cache(&mut scope).map_err(err)?;
        return Ok(scope);
    }
    // The regional scope draws the coast list and the status area (OA-DSP-108, OA-DSP-109) through
    // the replay's own functions. Their rows were reserved with the replay's lists above.
    scope.furniture = profile.furniture;
    if profile.furniture {
        let layout = furniture_layout(status_plan.top_inset_px());
        furniture_fits(
            layout,
            profile.max_tracks,
            profile.frame_width,
            profile.frame_height,
        )?;
        scope.furniture_tops_px = Some((layout.coast_top_px, layout.status_top_px));
    }
    // Under the data blocks, so an alert tag over a row of the furniture stays on top.
    scope.furniture_layer = oa_display::core::traffic::LAYER_LEADER;
    let (family_text_rows, family_text_bytes) = alert_family_text_reservation()?;
    let interaction_caps = oa_display::list::ListCaps {
        // One current conflict connector and one label per retained active alert, and the dashes
        // of the doubted connectors that are dashed; MSAW markers add one dashed ring each (shared marker reservation).
        lines: interaction_lines(&profile),
        rects: 1,
        // The marker reservation is shared by MSAW and final-monitor. Runtime admission checks
        // their combined maximum against this existing per-profile row and header allowance.
        circles: profile.max_tracks * oa_display::core::alert_markers::ALERT_CIRCLES_PER_MARKER,
        polylines: 0,
        poly_vertices: 0,
        texts: status_aux_text_rows()?
            + profile.max_tracks * oa_display::core::alert_markers::ALERT_TEXTS_PER_MARKER
            + family_text_rows
            + profile.max_open_alerts
            + oa_scope_core::frame::RAW_FAILURE_BANNER_ROWS,
        text_bytes: status_aux_text_bytes()?
            + profile.max_tracks * oa_display::core::alert_markers::ALERT_TEXT_BYTES_PER_MARKER
            + family_text_bytes
            + profile.max_open_alerts * CA_LABEL_BYTES
            + RAW_FAILURE_TEXT_BYTES,
    };
    let mut caps =
        oa_display::traffic::caps_add(&scope.list.caps, &interaction_caps).map_err(err)?;
    if profile.weather_cells > 0 {
        caps = oa_display::traffic::caps_add(
            &caps,
            &oa_display::core::weather::weather_caps(
                profile.weather_cells,
                profile.frame_width,
                profile.frame_height,
            ),
        )
        .map_err(err)?;
    }
    scope.list = oa_display::list::list_new(caps).map_err(err)?;
    oa_scope_core::frame::replay_fit_raster_scratch(&mut scope).map_err(err)?;
    Ok(scope)
}

/// Bytes the raw picture's two lines may take: the notice, and the age line at its longest with the
/// count of what is not shown.
pub const RAW_FAILURE_TEXT_BYTES: usize = RAW_FAILURE_BANNER.len() + 64;

/// The notice of the raw picture (OA-DSP-146).
pub const RAW_FAILURE_BANNER: &str = "TRACKING FAILED - RAW POSITIONS ONLY";

/// The display's tables for a profile, its policy table left empty: it is the engine's published
/// one for the length of a draw ([`surveillance_draw_published`]), one buffer, not two.
pub fn published_policy_scratch(profile: ScopeProfile) -> DisplayScratch {
    let mut scratch = DisplayScratch::new(profile.max_tracks, profile.render_scope);
    scratch.policies = Vec::new();
    if profile.render_scope && profile.weather_cells > 0 {
        scratch = scratch.with_weather(
            profile.weather_cells,
            (profile.frame_width, profile.frame_height),
        );
    }
    scratch
}
