//! Current MSAW alert markers (**core**, B1, A3): bounded plain observations to display-list
//! primitives. This presenter does not decide alert state or move a marker to an alert origin.
//!
//! At most [`MAX_ALERT_MARKERS`] whole 16-byte records (2,048 bytes) are drawn per call; the
//! budgeted APIs validate the complete borrowed input and report any undisplayed tail. Records
//! must be ordered by unique positive aircraft address. Validation, view-width checks and
//! list-capacity checks finish before any display-list mutation. Renderer-owned budgets use the
//! same typed headings and font metrics as presentation, including a dedicated overflow row.

use crate::core::list::{
    push_circle, push_line, push_text, DisplayError, DisplayList, ALIGN_CENTRE, ALIGN_LEFT,
};
use crate::core::palette;
use crate::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use crate::core::project::{project, Projection};
use crate::core::status_strip::{
    regional_status_plan_with, RegionalStatusPlan, StatusStripPlacement, StatusStripRow,
};
use crate::core::text::{text_new, text_push_char, text_push_dec, text_push_str, text_str};

/// Fixed records read by one presentation call. The regional bridge uses a smaller limit of 32.
pub const MAX_ALERT_MARKERS: usize = 128;
/// Worst case circle table reservation for one marker (outer and inner rings).
pub const ALERT_CIRCLES_PER_MARKER: usize = 2;
/// Each marker reserves room for one short state label, whether or not it is visible.
pub const ALERT_TEXTS_PER_MARKER: usize = 1;
/// Header text rows reserved independently of their current decimal values.
pub const ALERT_HEADER_TEXTS: usize = 1;
/// MSAW header reservation at the 128-marker count bound.
pub const MSAW_HEADER_TEXT_BYTES: usize = 64;
/// Maximum final-degraded header size at the 128-marker count bounds.
pub const FINAL_MONITOR_HEADER_TEXT_BYTES: usize = 77;
/// Largest typed alert header reservation, retained for callers reserving either mode.
pub const ALERT_HEADER_TEXT_BYTES: usize = FINAL_MONITOR_HEADER_TEXT_BYTES;
/// Bytes of an identity label: a callsign (eight characters) or an address in hex (at most eight
/// digits).
pub const IDENTITY_TEXT_BYTES: usize = 8;
pub const ALERT_TEXT_BYTES_PER_MARKER: usize = 1;
/// A marker whose aircraft is in doubt draws its outermost ring as this many dashes (lines).
pub const ALERT_DASHES_PER_RING: usize = 12;
/// Worst case line table reservation for one marker: one dashed ring.
pub const ALERT_LINES_PER_MARKER: usize = ALERT_DASHES_PER_RING;
/// Sentinel used when `position_known` is zero.
pub const NO_POSITION_E7: i32 = i32::MIN;
const ALERT_LAYER: u8 = 13;
const ALERT_TEXT_SIZE: u8 = 10;
const ALERT_OUTER_RADIUS_PX: i32 = 16;
const ALERT_INNER_RADIUS_PX: i32 = 12;
const MIN_ALERT_VIEW_WIDTH: u32 = 500;

/// Aircraft on a final segment the final monitor did not evaluate on this frame, by the reason.
/// Shown as one strip row only when one of them is not zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FinalNotMonitored {
    /// Left out because their last prediction is 4.8 s old or older.
    pub stale: u16,
    /// Left out because their uncertainty is above the pair's adapted clearance.
    pub uncertain: u16,
    /// Left out because the segment held more than the core takes in one update.
    pub capacity: u16,
}

impl FinalNotMonitored {
    fn any(self) -> bool {
        self.stale != 0 || self.uncertain != 0 || self.capacity != 0
    }
}

/// The most a count in the not-monitored text shows. The counts come from the tracks on a final
/// segment, far below it; the limit only fixes the longest text the row is reserved for.
const NOT_MONITORED_SHOWN_MAX: u16 = 999;

#[derive(Clone, Copy)]
enum AlertHeaderSource {
    Msaw,
    FinalMonitor { degraded: bool },
}

/// Typed heading and overflow identity used by admission and frame presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertRenderKind {
    Msaw,
    FinalMonitor { degraded: bool },
}

/// Per-cycle MSAW alerts refused by the producer's retained open table, split by core grade.
/// These counts do not represent examined rows or positions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct ProducerRefusalCounts {
    pub caution: u64,
    pub warning: u64,
}
const _: () = assert!(core::mem::size_of::<ProducerRefusalCounts>() == 16);

#[derive(Clone, Copy, Default)]
#[repr(C)]
struct ProducerRefusalInput {
    graded: ProducerRefusalCounts,
    ungraded: u64,
}
const _: () = assert!(core::mem::size_of::<ProducerRefusalInput>() == 24);

impl From<AlertRenderKind> for AlertHeaderSource {
    fn from(kind: AlertRenderKind) -> Self {
        match kind {
            AlertRenderKind::Msaw => Self::Msaw,
            AlertRenderKind::FinalMonitor { degraded } => Self::FinalMonitor { degraded },
        }
    }
}

/// Fixed display-list and geometry needs for one alert family at an admitted input/allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertRenderBudget {
    pub circles: usize,
    pub lines: usize,
    pub texts: usize,
    pub text_bytes: usize,
    pub minimum_width_px: u32,
    pub minimum_top_inset_px: u32,
}

const fn px(value: i32) -> i32 {
    value * 16
}

/// MSAW state, shown with shape and a one-letter label as well as alert colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MarkerState {
    Caution = 0,
    Warning = 1,
    ProtectionLost = 2,
}
const _: () = assert!(core::mem::size_of::<MarkerState>() == 1);

/// One current MSAW alert and its current observed position. Unknown position never becomes a
/// guessed point; a known position is projected at the observation coordinates supplied here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct AlertMarker {
    pub address: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub state: MarkerState,
    pub position_known: u8,
    pub reserved: [u8; 2],
}
const _: () = assert!(core::mem::size_of::<AlertMarker>() == 16);

/// Whether a marker's aircraft is in doubt, parallel to the marker slice (the marker record
/// itself stays 16 bytes). Set when any doubt flag of the alert is set (the MSAW
/// `AF_RATE_UNKNOWN`, `AF_COAST`, `AF_UNCERTAIN`, `AF_IDENTITY_UNCONFIRMED`,
/// `AF_STALE_EXTRAPOLATED` bits); the marker's outermost ring is then dashed instead of solid.
/// The footprint is the same either way, so a dense field packs as before.
pub type MarkerDoubt = bool;

fn push_hex(text: &mut crate::core::text::TextBuf, value: u32) {
    let mut started = false;
    for shift in (0..8).rev() {
        let digit = (value >> (shift * 4)) & 0xf;
        // At least six digits: an ICAO address is 24 bits.
        if digit != 0 || started || shift < 6 {
            started = true;
            text_push_char(
                text,
                if digit < 10 {
                    b'0' + digit as u8
                } else {
                    b'A' + (digit - 10) as u8
                },
            );
        }
    }
}

/// The identity text of an aircraft: its callsign, or its address in hex when it has none (or
/// one that is not plain letters and digits).
pub fn identity_label(callsign: &[u8; 8], address: u32) -> crate::core::text::TextBuf {
    let mut text = text_new();
    let end = callsign
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(callsign.len());
    let name = callsign.get(..end).unwrap_or_default();
    if !name.is_empty() && name.iter().all(u8::is_ascii_alphanumeric) {
        for &byte in name {
            text_push_char(&mut text, byte);
        }
    } else {
        push_hex(&mut text, address);
    }
    text
}

/// Counts for one presentation call. `examined` counts supplied retained rows; aggregate severity
/// counts include all validated supplied rows; `omitted` also includes checked producer-reported
/// rows that could not be retained. `drawn` counts selected visible points within the budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct MarkerStats {
    pub examined: u64,
    pub drawn: u64,
    pub off_map: u64,
    pub unlocated: u64,
    pub caution: u64,
    pub warning: u64,
    pub protection_lost: u64,
    pub omitted: u64,
}
const _: () = assert!(core::mem::size_of::<MarkerStats>() == 64);

// A7.2: cold struct, size guard waived (one bounded SoA selection bundle per presentation call).
struct ValidatedMarkerSet {
    stats: MarkerStats,
    states: [MarkerState; MAX_ALERT_MARKERS],
    projected: [Option<(i32, i32)>; MAX_ALERT_MARKERS],
    doubts: [MarkerDoubt; MAX_ALERT_MARKERS],
    visible_count: usize,
    visible_high_severity: usize,
    refused_warning: u64,
}

#[derive(Clone, Copy)]
struct AlertPresentationMode<'a> {
    header_source: AlertHeaderSource,
    /// Doubt of the visible markers, parallel to them; `None` draws every ring solid.
    doubts: Option<&'a [MarkerDoubt]>,
    sizes: &'a TextSizes,
    not_monitored: FinalNotMonitored,
}

fn bad_alert(what: &'static str) -> DisplayError {
    DisplayError::BadView(what)
}

fn final_monitor_severity(value: u8) -> Result<FinalMonitorSeverity, DisplayError> {
    match value {
        0 => Ok(FinalMonitorSeverity::Caution),
        1 => Ok(FinalMonitorSeverity::Warning),
        2 => Ok(FinalMonitorSeverity::ProtectionLost),
        _ => Err(bad_alert(
            "final monitor severity must be zero, one, or two",
        )),
    }
}

fn ensure_room(
    table: &'static str,
    used: usize,
    needed: usize,
    capacity: usize,
) -> Result<(), DisplayError> {
    if used
        .checked_add(needed)
        .is_some_and(|requested| requested <= capacity)
    {
        Ok(())
    } else {
        Err(DisplayError::Full { table, capacity })
    }
}

fn position_on_map(p: &Projection, (x, y): (i32, i32)) -> bool {
    let x = i64::from(x);
    let y = i64::from(y);
    // Classification follows the supplied position, not whether the full warning halo fits.
    // The rasterizer clips a marker centered inside the map at the frame edge.
    x >= 0
        && x < i64::from(p.width) * 16
        && y >= i64::from(p.top_inset) * 16
        && y < i64::from(p.height) * 16
}

fn increment(counter: &mut u64) -> Result<(), DisplayError> {
    *counter = counter.checked_add(1).ok_or(DisplayError::TooLarge {
        what: "alert marker aggregate count",
        requested: u128::MAX,
        limit: u64::MAX as u128,
    })?;
    Ok(())
}

fn header(stats: MarkerStats, source: AlertHeaderSource) -> crate::core::text::TextBuf {
    let mut text = text_new();
    match source {
        AlertHeaderSource::Msaw => text_push_str(&mut text, "MSAW"),
        AlertHeaderSource::FinalMonitor { degraded: false } => text_push_str(&mut text, "FINAL"),
        AlertHeaderSource::FinalMonitor { degraded: true } => {
            text_push_str(&mut text, "FINAL DEGRADED")
        }
    }
    text_push_str(&mut text, " WARNING ");
    text_push_dec(&mut text, stats.warning, 0);
    text_push_str(&mut text, " CAUTION ");
    text_push_dec(&mut text, stats.caution, 0);
    match source {
        AlertHeaderSource::Msaw => text_push_str(&mut text, " LOST "),
        AlertHeaderSource::FinalMonitor { .. } => text_push_str(&mut text, " PROTECTION LOST "),
    }
    text_push_dec(&mut text, stats.protection_lost, 0);
    text_push_str(&mut text, " OFF ");
    text_push_dec(&mut text, stats.off_map, 0);
    text_push_str(&mut text, " UNLOCATED ");
    text_push_dec(&mut text, stats.unlocated, 0);
    text
}

fn partial_header(
    source: AlertHeaderSource,
    has_protection_lost: bool,
) -> crate::core::text::TextBuf {
    let mut text = text_new();
    match source {
        AlertHeaderSource::Msaw if has_protection_lost => {
            text_push_str(&mut text, "MSAW PROTECTION LOST PARTIAL")
        }
        AlertHeaderSource::Msaw => text_push_str(&mut text, "MSAW PARTIAL"),
        AlertHeaderSource::FinalMonitor { degraded: false } => {
            if has_protection_lost {
                text_push_str(&mut text, "FINAL PROTECTION LOST PARTIAL")
            } else {
                text_push_str(&mut text, "FINAL PARTIAL")
            }
        }
        AlertHeaderSource::FinalMonitor { degraded: true } => {
            text_push_str(&mut text, "FINAL DEGRADED PROTECTION LOST PARTIAL");
        }
    }
    text
}

fn required_row_width_px(
    placement: StatusStripPlacement,
    text: &crate::core::text::TextBuf,
) -> Result<u32, DisplayError> {
    if crate::core::text::text_clipped(text) {
        return Err(bad_alert("status row exceeds its fixed text buffer"));
    }
    let bounds = placement.bounds_for(text_str(text))?;
    u32::try_from(bounds.x1).map_err(|_| DisplayError::TooLarge {
        what: "status row width",
        requested: u128::from(bounds.x1.unsigned_abs()),
        limit: u32::MAX as u128,
    })
}

/// The row under the heading: what was not drawn, and for the final monitor what was not
/// monitored. With both the two read one after the other on the row.
fn overflow_text(
    source: AlertHeaderSource,
    omitted: u64,
    refused_warning: u64,
    not_monitored: FinalNotMonitored,
) -> crate::core::text::TextBuf {
    let mut text = text_new();
    if omitted == 0 && not_monitored.any() {
        text_push_str(&mut text, "FINAL");
        push_not_monitored(&mut text, not_monitored);
        return text;
    }
    match source {
        AlertHeaderSource::Msaw => text_push_str(&mut text, "MSAW +"),
        AlertHeaderSource::FinalMonitor { .. } => text_push_str(&mut text, "FINAL +"),
    }
    text_push_dec(&mut text, omitted, 0);
    text_push_str(&mut text, " NOT SHOWN");
    if matches!(source, AlertHeaderSource::FinalMonitor { .. })
        && not_monitored.any()
        && omitted <= FINAL_ROW_OMITTED_MAX
    {
        text_push_str(&mut text, ";");
        push_not_monitored(&mut text, not_monitored);
    }
    if matches!(source, AlertHeaderSource::Msaw) && refused_warning > 0 {
        text_push_str(&mut text, " (");
        text_push_dec(&mut text, refused_warning, 0);
        text_push_str(&mut text, " WARNING)");
    }
    text
}

fn push_not_monitored(text: &mut crate::core::text::TextBuf, counts: FinalNotMonitored) {
    text_push_str(text, " NOT MONITORED STALE ");
    text_push_dec(
        text,
        u64::from(counts.stale.min(NOT_MONITORED_SHOWN_MAX)),
        0,
    );
    text_push_str(text, " UNCERTAIN ");
    text_push_dec(
        text,
        u64::from(counts.uncertain.min(NOT_MONITORED_SHOWN_MAX)),
        0,
    );
    text_push_str(text, " CAPACITY ");
    text_push_dec(
        text,
        u64::from(counts.capacity.min(NOT_MONITORED_SHOWN_MAX)),
        0,
    );
}

/// The most omitted markers the final monitor's row shows beside the aircraft not monitored. A
/// frame cannot omit more: the producer's rows are bounded far below it. If one ever did, the row
/// would read the omitted count alone.
const FINAL_ROW_OMITTED_MAX: u64 = 999;

/// The longest text the final monitor's second row can hold: the most omitted digits with every
/// count at its shown maximum.
pub const FINAL_ROW_MAX_CHARS: usize = "FINAL +".len()
    + 3
    + " NOT SHOWN".len()
    + ";".len()
    + " NOT MONITORED STALE ".len()
    + 3
    + " UNCERTAIN ".len()
    + 3
    + " CAPACITY ".len()
    + 3;

fn maximum_header_stats(source: AlertHeaderSource, total: usize) -> MarkerStats {
    let mut category_best = MarkerStats::default();
    let mut category_len = 0;
    for warning in 0..=total {
        for caution in 0..=total - warning {
            let lost = total - warning - caution;
            let candidate = MarkerStats {
                warning: u64::try_from(warning).unwrap_or(u64::MAX),
                caution: u64::try_from(caution).unwrap_or(u64::MAX),
                protection_lost: u64::try_from(lost).unwrap_or(u64::MAX),
                ..MarkerStats::default()
            };
            let candidate_len = text_str(&header(candidate, source)).len();
            if candidate_len > category_len {
                category_best = candidate;
                category_len = candidate_len;
            }
        }
    }
    let mut best = category_best;
    let mut best_len = 0;
    for off_map in 0..=total {
        for unlocated in 0..=total - off_map {
            let mut candidate = category_best;
            candidate.off_map = u64::try_from(off_map).unwrap_or(u64::MAX);
            candidate.unlocated = u64::try_from(unlocated).unwrap_or(u64::MAX);
            let candidate_len = text_str(&header(candidate, source)).len();
            if candidate_len > best_len {
                best = candidate;
                best_len = candidate_len;
            }
        }
    }
    best
}

/// Lines one marker of this family can need: MSAW markers draw a dashed ring for doubt, final
/// monitor markers carry no doubt.
fn dash_lines_per_marker(source: AlertHeaderSource) -> usize {
    match source {
        AlertHeaderSource::Msaw => ALERT_LINES_PER_MARKER,
        AlertHeaderSource::FinalMonitor { .. } => 0,
    }
}

/// Derive the family's display-list needs and minimum view geometry from its real headings.
///
/// `marker_budget` bounds drawn rows. The visible overflow row is always reserved, including for
/// unexpected input beyond the producer's declared bound.
pub fn alert_render_budget(
    kind: AlertRenderKind,
    marker_budget: usize,
) -> Result<AlertRenderBudget, DisplayError> {
    alert_render_budget_with(kind, marker_budget, &TEXT_SIZES_TODAY)
}

/// [`alert_render_budget`] for a strip drawn at `sizes`.
pub fn alert_render_budget_with(
    kind: AlertRenderKind,
    marker_budget: usize,
    sizes: &TextSizes,
) -> Result<AlertRenderBudget, DisplayError> {
    if marker_budget > MAX_ALERT_MARKERS {
        return Err(DisplayError::TooLarge {
            what: "alert rendering budget",
            requested: marker_budget as u128,
            limit: MAX_ALERT_MARKERS as u128,
        });
    }
    let source = AlertHeaderSource::from(kind);
    let plan = regional_status_plan_with(sizes)?;
    let (heading_row, overflow_row) = alert_status_rows(&plan, source)?;
    let draws = marker_budget;
    let mut minimum_width_px = 0;
    let mut header_bytes = 0;
    for total in 0..=draws {
        let heading = header(maximum_header_stats(source, total), source);
        minimum_width_px = minimum_width_px.max(required_row_width_px(heading_row, &heading)?);
        header_bytes = header_bytes.max(text_str(&heading).len());
    }
    for has_protection_lost in [false, true] {
        let partial = partial_header(source, has_protection_lost);
        minimum_width_px = minimum_width_px.max(required_row_width_px(heading_row, &partial)?);
        header_bytes = header_bytes.max(text_str(&partial).len());
    }
    // The displayed omitted count is exact for every supported target's representable slice size.
    let overflow = overflow_text(
        source,
        u64::MAX,
        if matches!(source, AlertHeaderSource::Msaw) {
            u64::MAX
        } else {
            0
        },
        FinalNotMonitored::default(),
    );
    minimum_width_px = minimum_width_px.max(required_row_width_px(overflow_row, &overflow)?);
    let mut overflow_bytes = text_str(&overflow).len();
    if matches!(source, AlertHeaderSource::FinalMonitor { .. }) {
        let both = overflow_text(
            source,
            FINAL_ROW_OMITTED_MAX,
            0,
            FinalNotMonitored {
                stale: NOT_MONITORED_SHOWN_MAX,
                uncertain: NOT_MONITORED_SHOWN_MAX,
                capacity: NOT_MONITORED_SHOWN_MAX,
            },
        );
        overflow_bytes = overflow_bytes.max(text_str(&both).len());
    }
    let circles = draws
        .checked_mul(ALERT_CIRCLES_PER_MARKER)
        .ok_or(DisplayError::TooLarge {
            what: "alert circle budget",
            requested: u128::MAX,
            limit: u128::from(u32::MAX),
        })?;
    // Only MSAW markers carry doubt, so only they reserve dashes.
    let lines = draws
        .checked_mul(dash_lines_per_marker(source))
        .ok_or(DisplayError::TooLarge {
            what: "alert line budget",
            requested: u128::MAX,
            limit: u128::from(u32::MAX),
        })?;
    let texts = draws
        .checked_mul(ALERT_TEXTS_PER_MARKER)
        .and_then(|count| count.checked_add(ALERT_HEADER_TEXTS))
        .and_then(|count| count.checked_add(1))
        .ok_or(DisplayError::TooLarge {
            what: "alert text budget",
            requested: u128::MAX,
            limit: u128::from(u32::MAX),
        })?;
    let reserved_header_bytes = match source {
        AlertHeaderSource::Msaw => MSAW_HEADER_TEXT_BYTES,
        AlertHeaderSource::FinalMonitor { .. } => FINAL_MONITOR_HEADER_TEXT_BYTES,
    };
    let text_bytes = draws
        .checked_mul(ALERT_TEXT_BYTES_PER_MARKER)
        .and_then(|count| count.checked_add(header_bytes.max(reserved_header_bytes)))
        .and_then(|count| count.checked_add(overflow_bytes))
        .ok_or(DisplayError::TooLarge {
            what: "alert text byte budget",
            requested: u128::MAX,
            limit: u128::from(u32::MAX),
        })?;
    Ok(AlertRenderBudget {
        circles,
        lines,
        texts,
        text_bytes,
        minimum_width_px,
        minimum_top_inset_px: plan.top_inset_px(),
    })
}

/// Final-monitor severity in the presentation packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FinalMonitorSeverity {
    Caution = 0,
    Warning = 1,
    ProtectionLost = 2,
}
const _: () = assert!(core::mem::size_of::<FinalMonitorSeverity>() == 1);

/// Plain final-monitor packet. Unknown positions use the shared E7 sentinels; this presentation
/// adapter has no dependency on oa-runway or its decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct FinalMonitorMarker {
    pub address: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    /// Encoded `FinalMonitorSeverity` discriminant; unknown values are refused.
    pub severity: u8,
    pub position_known: u8,
    pub reserved: [u8; 2],
}
const _: () = assert!(core::mem::size_of::<FinalMonitorMarker>() == 16);

/// Append current alert markers and their bounded count header to an existing display list.
///
/// The view must provide the shared regional status-strip inset and at least 500 px of width.
/// Exact row width and list capacity requirements are checked before writing anything.
pub fn append_alert_markers(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
) -> Result<MarkerStats, DisplayError> {
    append_alert_markers_with(list, projection, markers, &TEXT_SIZES_TODAY)
}

/// [`append_alert_markers`] under a strip drawn at `sizes`.
pub fn append_alert_markers_with(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
    sizes: &TextSizes,
) -> Result<MarkerStats, DisplayError> {
    if markers.len() > MAX_ALERT_MARKERS {
        return Err(DisplayError::TooLarge {
            what: "MSAW alert marker records",
            requested: markers.len() as u128,
            limit: MAX_ALERT_MARKERS as u128,
        });
    }
    append_alert_markers_titled(
        list,
        projection,
        markers,
        TitledOptions {
            header_source: AlertHeaderSource::Msaw,
            marker_budget: MAX_ALERT_MARKERS,
            overflow_reserved: false,
            producer_omitted: ProducerRefusalInput::default(),
            doubts: None,
            sizes,
        },
    )
}

/// As [`append_alert_markers_with_budget_and_producer_refusals`], drawing the outermost ring of
/// each marker whose aircraft is in doubt dashed instead of solid. `doubts` must have one entry
/// per marker, in the same order; a different length is refused before anything is drawn.
pub fn append_alert_markers_with_doubt(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
    doubts: &[MarkerDoubt],
    marker_budget: usize,
    producer_refusals: ProducerRefusalCounts,
) -> Result<MarkerStats, DisplayError> {
    append_alert_markers_with_doubt_with(
        list,
        projection,
        markers,
        doubts,
        marker_budget,
        producer_refusals,
        &TEXT_SIZES_TODAY,
    )
}

/// [`append_alert_markers_with_doubt`] under a strip drawn at `sizes`.
pub fn append_alert_markers_with_doubt_with(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
    doubts: &[MarkerDoubt],
    marker_budget: usize,
    producer_refusals: ProducerRefusalCounts,
    sizes: &TextSizes,
) -> Result<MarkerStats, DisplayError> {
    append_alert_markers_titled(
        list,
        projection,
        markers,
        TitledOptions {
            header_source: AlertHeaderSource::Msaw,
            marker_budget,
            overflow_reserved: true,
            producer_omitted: ProducerRefusalInput {
                graded: producer_refusals,
                ..ProducerRefusalInput::default()
            },
            doubts: Some(doubts),
            sizes,
        },
    )
}

/// Validate every final-monitor marker, draw the allocated prefix, and report omitted rows.
/// The borrowed producer slice may exceed [`MAX_ALERT_MARKERS`]; only rendered scratch is capped.
pub fn append_final_monitor_frame_with_budget(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[FinalMonitorMarker],
    degraded: bool,
    marker_budget: usize,
) -> Result<MarkerStats, DisplayError> {
    append_final_monitor_frame_with_budget_with(
        list,
        projection,
        markers,
        degraded,
        marker_budget,
        &TEXT_SIZES_TODAY,
    )
}

/// [`append_final_monitor_frame_with_budget`] under a strip drawn at `sizes`.
pub fn append_final_monitor_frame_with_budget_with(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[FinalMonitorMarker],
    degraded: bool,
    marker_budget: usize,
    sizes: &TextSizes,
) -> Result<MarkerStats, DisplayError> {
    append_final_monitor_frame_impl(
        list,
        projection,
        markers,
        degraded,
        marker_budget,
        FinalOptions {
            overflow_reserved: true,
            sizes,
            not_monitored: FinalNotMonitored::default(),
        },
    )
}

/// [`append_final_monitor_frame_with_budget_with`] with the aircraft left out of the evaluation,
/// by reason. When any count is not zero the row under the heading says so.
pub fn append_final_monitor_frame_counted_with(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[FinalMonitorMarker],
    degraded: bool,
    not_monitored: FinalNotMonitored,
    marker_budget: usize,
    sizes: &TextSizes,
) -> Result<MarkerStats, DisplayError> {
    append_final_monitor_frame_impl(
        list,
        projection,
        markers,
        degraded,
        marker_budget,
        FinalOptions {
            overflow_reserved: true,
            sizes,
            not_monitored,
        },
    )
}

// A7.2: cold struct, size guard waived (one per call).
#[derive(Clone, Copy)]
struct FinalOptions<'a> {
    overflow_reserved: bool,
    sizes: &'a TextSizes,
    not_monitored: FinalNotMonitored,
}

fn append_final_monitor_frame_impl(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[FinalMonitorMarker],
    degraded: bool,
    marker_budget: usize,
    options: FinalOptions<'_>,
) -> Result<MarkerStats, DisplayError> {
    let FinalOptions {
        overflow_reserved,
        sizes,
        not_monitored,
    } = options;
    let plan = regional_status_plan_with(sizes)?;
    if projection.top_inset < plan.top_inset_px() || projection.height <= projection.top_inset {
        return Err(bad_alert(
            "final monitor markers do not fit the reserved view",
        ));
    }
    if marker_budget > MAX_ALERT_MARKERS {
        return Err(DisplayError::TooLarge {
            what: "final monitor draw budget",
            requested: marker_budget as u128,
            limit: MAX_ALERT_MARKERS as u128,
        });
    }
    let source = AlertHeaderSource::FinalMonitor { degraded };
    let validated = validate_and_project_markers(
        projection,
        markers.iter().map(final_marker_as_alert),
        marker_budget,
        ProducerRefusalInput::default(),
        overflow_reserved,
        None,
    )?;
    let visible = validated
        .states
        .get(..validated.visible_count)
        .ok_or_else(|| bad_alert("final monitor visible state extent"))?;
    append_validated_markers(
        list,
        projection,
        visible,
        validated.stats,
        &validated.projected,
        validated.refused_warning,
        AlertPresentationMode {
            header_source: source,
            doubts: None,
            sizes,
            not_monitored,
        },
    )
}

fn final_marker_as_alert(marker: &FinalMonitorMarker) -> Result<AlertMarker, DisplayError> {
    let severity = final_monitor_severity(marker.severity)?;
    Ok(AlertMarker {
        address: marker.address,
        lat_e7: marker.lat_e7,
        lon_e7: marker.lon_e7,
        state: match severity {
            FinalMonitorSeverity::Caution => MarkerState::Caution,
            FinalMonitorSeverity::Warning => MarkerState::Warning,
            FinalMonitorSeverity::ProtectionLost => MarkerState::ProtectionLost,
        },
        position_known: marker.position_known,
        reserved: marker.reserved,
    })
}

fn validate_marker_position(
    projection: &Projection,
    marker: AlertMarker,
    stats: &mut MarkerStats,
) -> Result<Option<(i32, i32)>, DisplayError> {
    match marker.position_known {
        0 => {
            if marker.lat_e7 != NO_POSITION_E7 || marker.lon_e7 != NO_POSITION_E7 {
                return Err(bad_alert("unknown MSAW position must use both sentinels"));
            }
            increment(&mut stats.unlocated)?;
            Ok(None)
        }
        1 => {
            if !(-900_000_000..=900_000_000).contains(&marker.lat_e7)
                || !(-1_800_000_000..=1_800_000_000).contains(&marker.lon_e7)
            {
                return Err(bad_alert(
                    "known MSAW position is outside coordinate bounds",
                ));
            }
            match project(projection, marker.lat_e7, marker.lon_e7) {
                Some(point) if position_on_map(projection, point) => Ok(Some(point)),
                _ => {
                    increment(&mut stats.off_map)?;
                    Ok(None)
                }
            }
        }
        _ => Err(bad_alert("MSAW position-known flag must be zero or one")),
    }
}

/// True when a known position projects onto the map area, where a marker there would be drawn
/// (the test `append_alert_markers` applies before counting an alert off the map).
pub fn marker_on_map(projection: &Projection, lat_e7: i32, lon_e7: i32) -> bool {
    project(projection, lat_e7, lon_e7).is_some_and(|point| position_on_map(projection, point))
}

fn select_visible_marker(
    selected: &mut ValidatedMarkerSet,
    (state, point, doubt): (MarkerState, Option<(i32, i32)>, MarkerDoubt),
    marker_budget: usize,
    prioritize: bool,
) -> Result<(), DisplayError> {
    let high_severity = matches!(state, MarkerState::Warning | MarkerState::ProtectionLost);
    let selected_index = if prioritize && high_severity {
        if selected.visible_high_severity >= marker_budget {
            None
        } else {
            let insertion = selected.visible_high_severity;
            let next_count = selected.visible_count.saturating_add(1).min(marker_budget);
            if selected.visible_count == marker_budget
                && selected
                    .projected
                    .get(selected.visible_count.saturating_sub(1))
                    .copied()
                    .flatten()
                    .is_some()
            {
                selected.stats.drawn = selected
                    .stats
                    .drawn
                    .checked_sub(1)
                    .ok_or_else(|| bad_alert("selected marker count underflow"))?;
            }
            for destination in (insertion.saturating_add(1)..next_count).rev() {
                let source = destination
                    .checked_sub(1)
                    .ok_or_else(|| bad_alert("marker selection source underflow"))?;
                let prior_state = *selected
                    .states
                    .get(source)
                    .ok_or_else(|| bad_alert("selected source state index"))?;
                let prior_point = *selected
                    .projected
                    .get(source)
                    .ok_or_else(|| bad_alert("selected source projection index"))?;
                *selected
                    .states
                    .get_mut(destination)
                    .ok_or_else(|| bad_alert("selected destination state index"))? = prior_state;
                *selected
                    .projected
                    .get_mut(destination)
                    .ok_or_else(|| bad_alert("selected destination projection index"))? =
                    prior_point;
                let prior_doubt = *selected
                    .doubts
                    .get(source)
                    .ok_or_else(|| bad_alert("selected source doubt index"))?;
                *selected
                    .doubts
                    .get_mut(destination)
                    .ok_or_else(|| bad_alert("selected destination doubt index"))? = prior_doubt;
            }
            selected.visible_count = next_count;
            selected.visible_high_severity += 1;
            Some(insertion)
        }
    } else if selected.visible_count < marker_budget {
        let index = selected.visible_count;
        selected.visible_count += 1;
        Some(index)
    } else {
        None
    };
    if let Some(index) = selected_index {
        *selected
            .states
            .get_mut(index)
            .ok_or_else(|| bad_alert("alert visible state index"))? = state;
        *selected
            .projected
            .get_mut(index)
            .ok_or_else(|| bad_alert("alert projection index"))? = point;
        *selected
            .doubts
            .get_mut(index)
            .ok_or_else(|| bad_alert("alert doubt index"))? = doubt;
        if point.is_some() {
            increment(&mut selected.stats.drawn)?;
        }
    }
    Ok(())
}

fn validate_and_project_markers<I>(
    projection: &Projection,
    markers: I,
    marker_budget: usize,
    producer_omitted: ProducerRefusalInput,
    overflow_reserved: bool,
    doubts: Option<&[MarkerDoubt]>,
) -> Result<ValidatedMarkerSet, DisplayError>
where
    I: ExactSizeIterator<Item = Result<AlertMarker, DisplayError>>,
{
    let producer_total = producer_omitted
        .graded
        .caution
        .checked_add(producer_omitted.graded.warning)
        .and_then(|count| count.checked_add(producer_omitted.ungraded))
        .ok_or(DisplayError::TooLarge {
            what: "producer refusal count",
            requested: u128::from(producer_omitted.graded.caution)
                + u128::from(producer_omitted.graded.warning)
                + u128::from(producer_omitted.ungraded),
            limit: u64::MAX as u128,
        })?;
    let stats = MarkerStats::default();
    let states = [MarkerState::Caution; MAX_ALERT_MARKERS];
    let projected = [None; MAX_ALERT_MARKERS];
    let mut selected = ValidatedMarkerSet {
        stats,
        states,
        projected,
        doubts: [false; MAX_ALERT_MARKERS],
        visible_count: 0,
        visible_high_severity: 0,
        refused_warning: producer_omitted.graded.warning,
    };
    let input_count = markers.len();
    let prioritize = input_count > marker_budget;
    let mut previous_address = 0u32;
    for (index, item) in markers.enumerate() {
        let marker = item?;
        increment(&mut selected.stats.examined)?;
        if marker.address == 0 || marker.address <= previous_address {
            return Err(bad_alert(
                "MSAW addresses must be positive, unique and increasing",
            ));
        }
        previous_address = marker.address;
        if marker.reserved != [0; 2] {
            return Err(bad_alert("MSAW marker reserved bytes are nonzero"));
        }
        match marker.state {
            MarkerState::Caution => increment(&mut selected.stats.caution)?,
            MarkerState::Warning => increment(&mut selected.stats.warning)?,
            MarkerState::ProtectionLost => increment(&mut selected.stats.protection_lost)?,
        }
        let point = validate_marker_position(projection, marker, &mut selected.stats)?;
        if point.is_some() || !overflow_reserved {
            let doubt = doubts
                .and_then(|list| list.get(index))
                .copied()
                .unwrap_or_default();
            select_visible_marker(
                &mut selected,
                (marker.state, point, doubt),
                marker_budget,
                prioritize,
            )?;
        }
    }
    if overflow_reserved {
        let renderer_omitted = (input_count as u64)
            .checked_sub(selected.stats.drawn)
            .ok_or_else(|| bad_alert("drawn marker count exceeds input count"))?;
        let requested_omitted = u128::from(renderer_omitted) + u128::from(producer_total);
        selected.stats.omitted =
            renderer_omitted
                .checked_add(producer_total)
                .ok_or(DisplayError::TooLarge {
                    what: "combined omitted alert marker count",
                    requested: requested_omitted,
                    limit: u64::MAX as u128,
                })?;
    }
    Ok(selected)
}

fn checked_header(
    projection: &Projection,
    stats: MarkerStats,
    source: AlertHeaderSource,
    plan: &RegionalStatusPlan,
) -> Result<(crate::core::text::TextBuf, StatusStripPlacement), DisplayError> {
    // An alert that is off the map is counted in the heading ("OFF n") and the counts stay; only
    // a row lost for another reason (budget, producer refusal, no position) makes it partial.
    let text = if stats.omitted > stats.off_map {
        partial_header(source, stats.protection_lost > 0)
    } else {
        header(stats, source)
    };
    let (placement, _) = alert_status_rows(plan, source)?;
    if projection.width < required_row_width_px(placement, &text)? {
        return Err(bad_alert("alert count heading does not fit the view width"));
    }
    Ok((text, placement))
}

fn alert_status_rows(
    plan: &RegionalStatusPlan,
    source: AlertHeaderSource,
) -> Result<(StatusStripPlacement, StatusStripPlacement), DisplayError> {
    let (heading, overflow) = match source {
        AlertHeaderSource::Msaw => (StatusStripRow::MsawHeading, StatusStripRow::MsawOverflow),
        AlertHeaderSource::FinalMonitor { .. } => {
            (StatusStripRow::FinalHeading, StatusStripRow::FinalOverflow)
        }
    };
    let heading = plan
        .row(heading)
        .ok_or_else(|| bad_alert("alert heading row is unavailable"))?;
    let overflow = plan
        .row(overflow)
        .ok_or_else(|| bad_alert("alert overflow row is unavailable"))?;
    Ok((heading, overflow))
}

fn append_status_text(
    list: &mut DisplayList,
    placement: StatusStripPlacement,
    text: &str,
) -> Result<(), DisplayError> {
    placement.bounds_for(text)?;
    push_text(
        list,
        (placement.x_px() * 16, placement.y_px() * 16),
        placement.size(),
        ALIGN_LEFT,
        placement.colour(),
        placement.layer(),
        text,
    )
}

fn reserve_marker_output(
    list: &DisplayList,
    marker_count: usize,
    source: AlertHeaderSource,
    header_bytes: usize,
    overflow_bytes: usize,
    dashes: bool,
) -> Result<(), DisplayError> {
    let reserved_header_bytes = match source {
        AlertHeaderSource::Msaw => MSAW_HEADER_TEXT_BYTES,
        AlertHeaderSource::FinalMonitor { .. } => FINAL_MONITOR_HEADER_TEXT_BYTES,
    };
    let header_bytes = header_bytes.max(reserved_header_bytes);
    let needed_circles =
        marker_count
            .checked_mul(ALERT_CIRCLES_PER_MARKER)
            .ok_or(DisplayError::TooLarge {
                what: "MSAW circle reservation",
                requested: u128::MAX,
                limit: list.caps.circles as u128,
            })?;
    let needed_lines = marker_count
        .checked_mul(if dashes { ALERT_LINES_PER_MARKER } else { 0 })
        .ok_or(DisplayError::TooLarge {
            what: "MSAW line reservation",
            requested: u128::MAX,
            limit: list.caps.lines as u128,
        })?;
    let needed_texts = marker_count
        .checked_mul(ALERT_TEXTS_PER_MARKER)
        .and_then(|count| count.checked_add(ALERT_HEADER_TEXTS))
        .ok_or(DisplayError::TooLarge {
            what: "MSAW text reservation",
            requested: u128::MAX,
            limit: list.caps.texts as u128,
        })?;
    let needed_text_bytes = marker_count
        .checked_mul(ALERT_TEXT_BYTES_PER_MARKER)
        .and_then(|count| count.checked_add(header_bytes))
        .and_then(|count| count.checked_add(overflow_bytes))
        .ok_or(DisplayError::TooLarge {
            what: "MSAW text byte reservation",
            requested: u128::MAX,
            limit: list.caps.text_bytes as u128,
        })?;
    ensure_room(
        "circles",
        list.circles.x.len(),
        needed_circles,
        list.caps.circles,
    )?;
    ensure_room("lines", list.lines.x0.len(), needed_lines, list.caps.lines)?;
    let needed_texts = needed_texts
        .checked_add(if overflow_bytes > 0 { 1 } else { 0 })
        .ok_or(DisplayError::TooLarge {
            what: "MSAW overflow text reservation",
            requested: u128::MAX,
            limit: list.caps.texts as u128,
        })?;
    ensure_room("texts", list.texts.x.len(), needed_texts, list.caps.texts)?;
    ensure_room(
        "text bytes",
        list.text.len(),
        needed_text_bytes,
        list.caps.text_bytes,
    )
}

/// Cosine of `15 * k` degrees times 1024, for the 24 points of a dashed ring; the sine is the
/// cosine 18 entries on (a quarter turn back).
const RING_COS_1024: [i32; 24] = [
    1024, 989, 887, 724, 512, 265, 0, -265, -512, -724, -887, -989, -1024, -989, -887, -724, -512,
    -265, 0, 265, 512, 724, 887, 989,
];

/// A ring of `radius` drawn as dashes: every other 15 degree arc, as a chord. The dashes start on
/// the horizontal and vertical axes, so the ring spans the same extent as the solid circle. Alert
/// markers draw it in the alert colour and layer; the unplaced-block mark of a target
/// (`traffic::push_unplaced_mark`) draws it in the target colour on the symbol layer.
pub(crate) fn push_dashed_ring(
    list: &mut DisplayList,
    centre: (i32, i32),
    radius: i32,
    colour: u8,
    layer: u8,
) -> Result<(), DisplayError> {
    let at = |k: usize| {
        let table = |k: usize| RING_COS_1024.get(k % 24).copied().unwrap_or(0);
        let (cos, sin) = (table(k), table(k + 18));
        (
            centre.0.saturating_add(radius.saturating_mul(cos) / 1024),
            centre.1.saturating_add(radius.saturating_mul(sin) / 1024),
        )
    };
    for dash in 0..ALERT_DASHES_PER_RING {
        push_line(list, at(dash * 2), at(dash * 2 + 1), colour, layer)?;
    }
    Ok(())
}

fn append_marker_geometry(
    list: &mut DisplayList,
    states: &[MarkerState],
    projected: &[Option<(i32, i32)>; MAX_ALERT_MARKERS],
    doubts: Option<&[MarkerDoubt]>,
) -> Result<(), DisplayError> {
    for (index, state) in states.iter().enumerate() {
        let Some(point) = projected.get(index).copied().flatten() else {
            continue;
        };
        // Doubt about the aircraft: the outermost ring is dashed, never solid.
        let doubt = doubts.and_then(|doubts| doubts.get(index)).copied() == Some(true);
        let ring = |list: &mut DisplayList, radius: i32, dashed: bool| {
            if dashed {
                push_dashed_ring(list, point, radius, palette::ALERT, ALERT_LAYER)
            } else {
                push_circle(list, point, radius, palette::ALERT, ALERT_LAYER)
            }
        };
        match state {
            MarkerState::Caution => ring(list, px(ALERT_INNER_RADIUS_PX), doubt)?,
            MarkerState::Warning | MarkerState::ProtectionLost => {
                ring(list, px(ALERT_OUTER_RADIUS_PX), doubt)?;
                ring(list, px(ALERT_INNER_RADIUS_PX), false)?;
            }
        }
        push_text(
            list,
            (point.0, point.1 - px(i32::from(ALERT_TEXT_SIZE) / 2)),
            ALERT_TEXT_SIZE,
            ALIGN_CENTRE,
            palette::ALERT,
            ALERT_LAYER,
            match state {
                MarkerState::Caution => "C",
                MarkerState::Warning => "W",
                MarkerState::ProtectionLost => "L",
            },
        )?;
    }
    Ok(())
}

/// How one MSAW-style presentation call is configured.
// A7.2: cold struct, size guard waived (one per call).
#[derive(Clone, Copy)]
struct TitledOptions<'a> {
    header_source: AlertHeaderSource,
    marker_budget: usize,
    overflow_reserved: bool,
    producer_omitted: ProducerRefusalInput,
    doubts: Option<&'a [MarkerDoubt]>,
    sizes: &'a TextSizes,
}

fn append_alert_markers_titled(
    list: &mut DisplayList,
    projection: &Projection,
    markers: &[AlertMarker],
    options: TitledOptions<'_>,
) -> Result<MarkerStats, DisplayError> {
    let TitledOptions {
        header_source,
        marker_budget,
        overflow_reserved,
        producer_omitted,
        doubts,
        sizes,
    } = options;
    if doubts.is_some_and(|list| list.len() != markers.len()) {
        return Err(bad_alert("alert doubts must parallel the markers"));
    }
    let plan = regional_status_plan_with(sizes)?;
    if (!overflow_reserved && projection.width < MIN_ALERT_VIEW_WIDTH)
        || projection.top_inset < plan.top_inset_px()
        || projection.height <= projection.top_inset
    {
        return Err(bad_alert(if overflow_reserved {
            "budgeted alert markers require the reserved overflow strip"
        } else {
            "MSAW markers require width 500 and the shared status strip"
        }));
    }
    if list.faulted {
        return Err(bad_alert("MSAW markers cannot append to a faulted list"));
    }
    if marker_budget > MAX_ALERT_MARKERS {
        return Err(DisplayError::TooLarge {
            what: "alert marker draw budget",
            requested: marker_budget as u128,
            limit: MAX_ALERT_MARKERS as u128,
        });
    }
    let validated = validate_and_project_markers(
        projection,
        markers.iter().copied().map(Ok),
        marker_budget,
        producer_omitted,
        overflow_reserved,
        doubts,
    )?;
    let drawn_states = validated
        .states
        .get(..validated.visible_count)
        .ok_or_else(|| bad_alert("alert state draw extent"))?;
    append_validated_markers(
        list,
        projection,
        drawn_states,
        validated.stats,
        &validated.projected,
        validated.refused_warning,
        AlertPresentationMode {
            header_source,
            doubts: doubts.and(validated.doubts.get(..validated.visible_count)),
            sizes,
            not_monitored: FinalNotMonitored::default(),
        },
    )
}

fn append_validated_markers(
    list: &mut DisplayList,
    projection: &Projection,
    drawn_states: &[MarkerState],
    stats: MarkerStats,
    projected: &[Option<(i32, i32)>; MAX_ALERT_MARKERS],
    refused_warning: u64,
    mode: AlertPresentationMode<'_>,
) -> Result<MarkerStats, DisplayError> {
    if list.faulted {
        return Err(bad_alert("alert markers cannot append to a faulted list"));
    }
    let plan = regional_status_plan_with(mode.sizes)?;
    let (header_text, heading_row) = checked_header(projection, stats, mode.header_source, &plan)?;
    let (_, overflow_row) = alert_status_rows(&plan, mode.header_source)?;
    let overflow = (stats.omitted > 0 || mode.not_monitored.any()).then(|| {
        overflow_text(
            mode.header_source,
            stats.omitted,
            refused_warning,
            mode.not_monitored,
        )
    });
    let overflow_bytes = overflow.as_ref().map_or(0, |text| text_str(text).len());
    if let Some(text) = overflow.as_ref() {
        if projection.width < required_row_width_px(overflow_row, text)? {
            return Err(bad_alert(
                "alert overflow indication does not fit the reserved view",
            ));
        }
    }
    reserve_marker_output(
        list,
        drawn_states.len(),
        mode.header_source,
        text_str(&header_text).len(),
        overflow_bytes,
        mode.doubts.is_some(),
    )?;

    // All input, header and list budgets are checked before the first display-list write.
    append_marker_geometry(list, drawn_states, projected, mode.doubts)?;
    append_status_text(list, heading_row, text_str(&header_text))?;
    if let Some(text) = overflow.as_ref() {
        append_status_text(list, overflow_row, text_str(text))?;
    }
    Ok(stats)
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod position_boundary_tests {
    use super::*;
    use crate::core::project::projection_new;

    // Mutation killed: use closed right or bottom edges, or change the 1/16-pixel map bounds.
    // REQ: OA-DSP-077
    #[test]
    fn marker_centres_use_half_open_map_bounds_in_fixed_point_pixels() {
        let projection = projection_new(0, 0, 20.0, 800, 600, 160).unwrap();
        let left = 0;
        let top = 160 * 16;
        let right = 800 * 16;
        let bottom = 600 * 16;

        assert!(position_on_map(&projection, (left, top)));
        assert!(position_on_map(&projection, (right - 1, bottom - 1)));
        assert!(!position_on_map(&projection, (left - 1, top)));
        assert!(!position_on_map(&projection, (right, top)));
        assert!(!position_on_map(&projection, (left, top - 1)));
        assert!(!position_on_map(&projection, (left, bottom)));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod header_budget_tests {
    use super::*;

    fn digits(n: usize) -> usize {
        n.to_string().len()
    }

    // Longest heading over every warning/caution/lost split of `total` combined with every
    // off-map/unlocated split of `total`, found by plain enumeration of the digit widths.
    fn brute_force_longest_header(source: AlertHeaderSource, total: usize) -> usize {
        let fixed = text_str(&header(MarkerStats::default(), source)).len() - 5;
        let mut longest = 0;
        for warning in 0..=total {
            for caution in 0..=total - warning {
                let lost = total - warning - caution;
                let category = digits(warning) + digits(caution) + digits(lost);
                for off_map in 0..=total {
                    for unlocated in 0..=total - off_map {
                        let len = fixed + category + digits(off_map) + digits(unlocated);
                        longest = longest.max(len);
                    }
                }
            }
        }
        longest
    }

    // Mutation killed: replace maximum_header_stats with Default::default(), which no
    // alert_render_budget output can show because the partial heading and overflow row dominate.
    // REQ: OA-DSP-077
    #[test]
    fn maximum_header_stats_reaches_the_longest_heading_for_every_total() {
        for (source_index, source) in [
            AlertHeaderSource::Msaw,
            AlertHeaderSource::FinalMonitor { degraded: false },
            AlertHeaderSource::FinalMonitor { degraded: true },
        ]
        .into_iter()
        .enumerate()
        {
            for total in [0, 1, 9, 10, 128] {
                let stats = maximum_header_stats(source, total);
                assert_eq!(
                    text_str(&header(stats, source)).len(),
                    brute_force_longest_header(source, total),
                    "source {} total {total}",
                    source_index
                );
            }
        }
    }

    // Mutation killed: as above; pins the worst case a reader can see.
    // REQ: OA-DSP-077
    #[test]
    fn maximum_header_stats_for_the_full_budget_has_the_pinned_heading() {
        assert_eq!(
            text_str(&header(
                maximum_header_stats(AlertHeaderSource::Msaw, MAX_ALERT_MARKERS),
                AlertHeaderSource::Msaw
            )),
            "MSAW WARNING 10 CAUTION 10 LOST 108 OFF 10 UNLOCATED 100"
        );
        let degraded = AlertHeaderSource::FinalMonitor { degraded: true };
        assert_eq!(
            text_str(&header(
                maximum_header_stats(degraded, MAX_ALERT_MARKERS),
                degraded
            )),
            "FINAL DEGRADED WARNING 10 CAUTION 10 PROTECTION LOST 108 OFF 10 UNLOCATED 100"
        );
    }

    // The MSAW budget's text bytes are 128 markers + the 64-byte heading floor + the overflow
    // row; the overflow row (u64::MAX counts) dominates the width and the heading floor
    // dominates the heading bytes (the longest heading is 56 bytes), so only the pinned heading
    // above sees the search.
    // REQ: OA-DSP-077
    #[test]
    fn msaw_budget_for_the_full_marker_count_has_the_pinned_text_bytes() {
        let budget = alert_render_budget(AlertRenderKind::Msaw, MAX_ALERT_MARKERS).unwrap();
        assert_eq!(budget.text_bytes, 128 + 64 + 67);
    }

    // Derivation: aircraft left out for any one of the reasons alone are said; beside 999 markers
    // not shown the row still has them, which is its longest text, and at 1,000 it reads the omitted count alone.
    // Break: leave one reason out of `any`; make the limit 1,000.
    // REQ: OA-DSP-077
    #[test]
    fn the_final_row_says_each_count_alone_and_fits_its_reserved_length() {
        let row = |omitted, counts| {
            let source = AlertHeaderSource::FinalMonitor { degraded: true };
            text_str(&overflow_text(source, omitted, 0, counts)).to_owned()
        };
        for (stale, uncertain, capacity) in [(4, 0, 0), (0, 4, 0), (0, 0, 4)] {
            let alone = FinalNotMonitored {
                stale,
                uncertain,
                capacity,
            };
            let want = format!(
                "FINAL NOT MONITORED STALE {stale} UNCERTAIN {uncertain} CAPACITY {capacity}"
            );
            assert!(alone.any());
            assert_eq!(row(0, alone), want);
        }
        assert!(!FinalNotMonitored::default().any());
        let most = FinalNotMonitored {
            stale: u16::MAX,
            uncertain: u16::MAX,
            capacity: u16::MAX,
        };
        assert_eq!(row(999, most).len(), FINAL_ROW_MAX_CHARS);
        assert_eq!(row(1_000, most), "FINAL +1000 NOT SHOWN");
    }
}
