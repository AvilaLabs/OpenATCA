//! The reference display's drawing of the scope (row w2-73, step 1b): the base of the picture is
//! drawn from the decoded presentation frame (`docs/interface/PRESENTATION_FRAME.md`) and from
//! nothing the engine holds. The engine decided what is alerted, against which aircraft, at what
//! grade, in what order and which statuses stand; this module decides where on this display's map
//! it goes, and what became of it there (off the map, no position, no room for a block).
//!
//! Drawn from the frame here: the targets and their data blocks, the block policy, the alert
//! marks on the blocks, the conflict connectors and list, the terrain markers and list, the
//! banner, the status lines and the inhibition outlines, the data age, the coast list, and the
//! first reports.
//!
//! Also drawn from the frame: the sectors the position holds, the status line of the ownership the
//! picture is finished with, and the position doubt of a block. What the control pass adds over the
//! base is in `controls.rs`.
//!
//! The raw picture of a frame whose tracking failed is drawn the same way: the engine publishes the
//! bare positions as tracks with no flag and a symbol-only policy, and the notice as a status.
//!
//! Class: shell. Nothing here names the surveillance session: the display's own state comes in as
//! [`DisplayParts`] and the frame as data. A test reads this file and refuses any such name.

use crate::block_grid::BlockGrid;
use crate::block_marks::{flash_clock_ns, held_ownership_marks_into, scene_marks_from, SceneMarks};
use crate::declutter::{
    alert_list_band_top, alert_list_pitch, append_first_reports_at, append_unplaced_marks,
    blockless_targets, capture_overlay_base, checked_scope_info, declutter_blocks, err, keep_marks,
    push_status_band_into, render_ca_pairs, yield_map_labels_against_appended_text, BlockCounts,
    BlockGroup, BlockPass, CaOverlayStats, CaPairDraw, CaPairState, OverlayBase,
    CA_DASHED_CONNECTORS, CA_LABEL_LAYER, CA_LIST_MARGIN_PX, CA_LIST_ROWS, MSAW_LIST_ROWS,
};
use oa_display::core::alert_markers::{
    marker_on_map, AlertMarker, MarkerState, MarkerStats, NO_POSITION_E7,
};
use oa_display::core::profile::TextSizes;
use oa_display::core::project::project;
use oa_display::core::safety::{
    PictureInhibit, PictureLine, PictureLineKind, SafetyStats, MAX_BANNER_LINES,
};
use oa_display::core::traffic::{
    flash_at, targets_clear, targets_columns, AlertState, BlockAlertMark, BlockPointOut, Target,
    TrafficBlockDetail, TrafficBlockPolicy, TrafficGround, TrafficStats, MARK_BLOCK_SUSPENDED,
    MARK_POSITION_DOUBT, T_CA_INHIBITED, T_R95_CLAMPED,
};
use oa_display_interface as dif;
use oa_scope_core::frame::{replay_build_published, PictureInputs, Replay};
use oa_scope_core::rows::ConvertStats;

/// The label every conflict and terrain list row is drawn at, and the stamp of the frame.
const STAMP: &str = "REGIONAL RESEARCH";

/// The display's own buffers for one frame, reserved when the session starts.
// A7.2: cold struct, one per session.
#[derive(Debug, Default)]
pub struct DisplayScratch {
    /// The indexes (into the frame's tracks) of the tracks that carry a scope target, in address
    /// order.
    pub order: Vec<u32>,
    /// The block policy of each of those, in the same order.
    pub policies: Vec<TrafficBlockPolicy>,
    /// The vertices of the inhibition areas, in the frame's order.
    pub vertices: Vec<(i32, i32)>,
    /// The conflict pairs in the frame's order, as indexes of the frame's alerts, and what became
    /// of each on this display.
    pub pairs: Vec<(u32, CaPairState)>,
    /// The addresses of the tracks that carry one of the marks the display itself sets on a
    /// target (a target is not pushed with them).
    pub marked: Vec<u32>,
    /// The vertices of the outline being drawn.
    pub outline: Vec<(i32, i32)>,
    /// The final monitor's markers of the frame.
    pub final_markers: Vec<oa_display::core::alert_markers::FinalMonitorMarker>,
    /// The sectors the position holds, as the frame states them, and whether it states any.
    pub held: Vec<[u8; 8]>,
    pub held_known: bool,
    /// What the last draw made of the converging runway and wake rows of the strip.
    pub crda_notice: Option<String>,
    pub wake_notice: Option<String>,
    /// What the last draw made of each terrain alert, in the order of the list, for the presentation
    /// report: the alert's place in the frame, whether its row is in the list and whether its
    /// marker is on the map.
    pub terrain: Vec<(u32, bool, bool)>,
    /// Whether the last draw drew the final monitor, and how many markers it had room for.
    pub final_drawn: bool,
    pub final_budget: usize,
    /// How many converging runway ghosts and wake cues the last draw drew.
    pub ghosts_drawn: usize,
    pub cues_drawn: usize,
    /// The text the last draw put on the strip's track-loss row, as it fitted.
    pub loss_row: String,
    /// The nets whose every aircraft with an alert that row names or counts (`ALT`, `RTE`, `SUA`).
    pub strip_named: Vec<u8>,
    /// The places (in the frame's aural section) of the sounding events whose marker the last draw
    /// put on the screen.
    pub aural_shown: Vec<u16>,
    /// The alert keys of the marked emergencies the last draw gave a row.
    pub emergencies_listed: Vec<u32>,
    /// The weather rectangles of the frame being drawn, those of them that have a place, and the
    /// room the display was given to draw (0: it draws no weather, OA-DSP-192).
    pub wx_cells: Vec<oa_display::core::weather::WxCell>,
    pub wx_boxes: Vec<oa_display::core::weather::WxBox>,
    pub wx_room: usize,
    /// The no-coverage pattern outside the area the cells speak for, as pixel boxes, what it was laid
    /// for (the view and that area) and the stretches it had no room for: laid again when the view
    /// or the area moves, not at every draw.
    pub wx_pattern: Vec<(i32, i32, i32, i32)>,
    pub wx_pattern_of: Option<(
        oa_display::core::project::Projection,
        Option<oa_display::core::weather::WxExtent>,
    )>,
    pub wx_pattern_lost: u32,
    pub wx_pattern_room: usize,
    /// The rectangle rows of the legend swatches of the last draw, which the data blocks of a
    /// later pass keep clear of (OA-DSP-189); empty without a legend.
    pub wx_legend: std::ops::Range<usize>,
    /// What the last draw made of the weather layer: rectangles drawn and rectangles not drawn for
    /// want of room or a place (OA-DSP-191).
    pub wx_drawn: u32,
    pub wx_not_drawn: u32,
    /// The header of the weather layer of the frame being drawn, for the notice drawn after the
    /// rectangles (`None`: no weather to say anything of).
    pub wx_head: Option<WxHead>,
}

/// What the notice of the weather layer needs of its header.
// A7.2: cold struct, one per session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WxHead {
    pub mode: oa_display::core::weather::WxMode,
    pub state: oa_display::core::weather::WxState,
    pub refused: bool,
    pub outside: bool,
    pub not_sent: u32,
    pub text: String,
    pub not_drawn: u32,
    /// The display's own list had no room for the layer: the words are the display's.
    pub failed: bool,
}

impl DisplayScratch {
    pub fn new(max_tracks: usize, scope: bool) -> Self {
        let room = if scope { max_tracks } else { 0 };
        Self {
            order: Vec::with_capacity(room),
            policies: Vec::with_capacity(room),
            vertices: Vec::with_capacity(if scope {
                dif::INHIBIT_AREAS_MAX * (dif::INHIBIT_VERTICES_MAX + 1)
            } else {
                0
            }),
            pairs: Vec::with_capacity(if scope { 64 } else { 0 }),
            marked: Vec::with_capacity(room),
            outline: Vec::with_capacity(if scope { 64 } else { 0 }),
            final_markers: Vec::with_capacity(if scope { 64 } else { 0 }),
            held: Vec::with_capacity(if scope { 16 } else { 0 }),
            held_known: false,
            crda_notice: None,
            wake_notice: None,
            terrain: Vec::with_capacity(if scope { 64 } else { 0 }),
            final_drawn: false,
            final_budget: 0,
            ghosts_drawn: 0,
            cues_drawn: 0,
            loss_row: String::with_capacity(if scope { 512 } else { 0 }),
            strip_named: Vec::with_capacity(if scope { 3 } else { 0 }),
            aural_shown: Vec::with_capacity(if scope { 64 } else { 0 }),
            emergencies_listed: Vec::new(),
            wx_cells: Vec::new(),
            wx_boxes: Vec::new(),
            wx_room: 0,
            wx_pattern: Vec::new(),
            wx_pattern_of: None,
            wx_pattern_lost: 0,
            wx_pattern_room: 0,
            wx_legend: 0..0,
            wx_drawn: 0,
            wx_not_drawn: 0,
            wx_head: None,
        }
    }

    /// The same scratch with room for `cells` weather rectangles and the no-coverage pattern on a
    /// screen of `width` by `height` pixels, which the scope's list must have been given as well
    /// ([`crate::setup::ScopeProfile::weather_cells`]).
    pub fn with_weather(mut self, cells: usize, (width, height): (u32, u32)) -> Self {
        self.wx_cells = Vec::with_capacity(dif::WX_CELLS_MAX);
        self.wx_boxes = Vec::with_capacity(cells);
        self.wx_room = cells;
        self.wx_pattern_room = oa_display::core::weather::pattern_room(width, height);
        self.wx_pattern = Vec::with_capacity(self.wx_pattern_room);
        self
    }

    /// Empty tables with the room of `self`'s, for a checkpoint.
    pub fn empty_like(&self) -> Self {
        Self {
            order: Vec::with_capacity(self.order.capacity()),
            policies: Vec::with_capacity(self.policies.capacity()),
            vertices: Vec::with_capacity(self.vertices.capacity()),
            pairs: Vec::with_capacity(self.pairs.capacity()),
            marked: Vec::with_capacity(self.marked.capacity()),
            outline: Vec::with_capacity(self.outline.capacity()),
            final_markers: Vec::with_capacity(self.final_markers.capacity()),
            held: Vec::with_capacity(self.held.capacity()),
            held_known: false,
            crda_notice: None,
            wake_notice: None,
            terrain: Vec::with_capacity(self.terrain.capacity()),
            final_drawn: false,
            final_budget: 0,
            ghosts_drawn: 0,
            cues_drawn: 0,
            loss_row: String::with_capacity(self.loss_row.capacity()),
            strip_named: Vec::with_capacity(self.strip_named.capacity()),
            aural_shown: Vec::with_capacity(self.aural_shown.capacity()),
            emergencies_listed: Vec::with_capacity(self.emergencies_listed.capacity()),
            wx_cells: Vec::with_capacity(self.wx_cells.capacity()),
            wx_boxes: Vec::with_capacity(self.wx_boxes.capacity()),
            wx_room: self.wx_room,
            wx_pattern: Vec::with_capacity(self.wx_pattern_room),
            wx_pattern_of: None,
            wx_pattern_lost: 0,
            wx_pattern_room: self.wx_pattern_room,
            wx_legend: 0..0,
            wx_drawn: 0,
            wx_not_drawn: 0,
            wx_head: None,
        }
    }
}

/// What the display draws with that is its own: the replay (the list, the target set, the data
/// block places), the declutter tables, the marks of the blocks and its settings.
// A7.2: cold struct, one per frame, borrows only.
pub struct DisplayParts<'a> {
    pub scope: &'a mut Replay,
    pub traffic_blocks: &'a mut Vec<BlockGroup>,
    pub symbol_only_targets: &'a mut Vec<u32>,
    pub block_grid: &'a mut BlockGrid,
    pub overlay_base: &'a mut Option<OverlayBase>,
    pub priority_text_start: &'a mut Option<usize>,
    pub map_labels_yielded: &'a mut usize,
    pub data_blocks_not_placed: &'a mut usize,
    pub data_blocks_decluttered: &'a mut usize,
    pub first_reports_shown: &'a mut u32,
    pub scene: &'a mut SceneMarks,
    pub scratch: &'a mut DisplayScratch,
    pub sizes: &'a TextSizes,
    /// The position this scope is, for the ownership marks of its blocks.
    pub scope_unit: Option<[u8; 8]>,
    /// The most terrain markers the display draws.
    pub msaw_marker_budget: usize,
}

/// What drawing the base found, for the frame's accounting.
// A7.2: cold struct, one per frame.
pub struct Drawn {
    pub ca_overlay: Option<CaOverlayStats>,
    pub safety_stats: SafetyStats,
    pub msaw_markers: Option<MarkerStats>,
    pub traffic_stats: TrafficStats,
    /// Targets drawn, and targets the engine published that are off this display's map.
    pub displayed: u32,
    pub off_map: u32,
}

// ---- from the frame ----

fn scope_of(track: &dif::TrackRecord) -> Option<&dif::ScopeTarget> {
    track.scope.as_ref()
}

/// The target the scope draws for a track: the columns the engine stated.
fn target_of(frame: &dif::PresentationFrame, track: &dif::TrackRecord) -> Option<Target> {
    let scope = scope_of(track)?;
    let mut trail = [(0i32, 0i32); oa_display::core::traffic::MAX_TRAIL];
    let first = usize::try_from(scope.first_trail).ok()?;
    let len = usize::from(scope.trail_len).min(trail.len());
    for (slot, point) in trail
        .iter_mut()
        .zip(frame.trail_points.get(first..first.checked_add(len)?)?)
    {
        *slot = (point.lat_e7, point.lon_e7);
    }
    Some(Target {
        lat_e7: track.lat_e7,
        lon_e7: track.lon_e7,
        alt_ft: scope.alt_ft,
        addr: track.key,
        ident: scope.ident,
        ident_age_s: scope.ident_age_s,
        ident_state: scope.ident_state,
        r95_m: f32::from_bits(scope.r95_m_bits),
        trail,
        callsign: scope.callsign,
        track_ddeg: scope.track_ddeg,
        gs_dkt: scope.gs_dkt,
        reacq_age_s: scope.reacq_age_s,
        flags: scope.flags & !SHELL_FLAGS,
        vrate_fpm: scope.vrate_fpm,
        trail_len: u8::try_from(len).ok()?,
        meas_age_s: scope.meas_age_s,
    })
}

/// The marks of a target that are set on it once it is in the set, not pushed with it.
const SHELL_FLAGS: u16 = T_CA_INHIBITED | T_R95_CLAMPED;

/// The block policy the engine chose for a track.
fn policy_of(track: &dif::TrackRecord, scope: &dif::ScopeTarget) -> TrafficBlockPolicy {
    TrafficBlockPolicy {
        address: track.key,
        detail: match scope.detail {
            dif::DETAIL_ALTITUDE_ONLY => TrafficBlockDetail::AltitudeOnly,
            dif::DETAIL_SYMBOL_ONLY => TrafficBlockDetail::SymbolOnly,
            _ => TrafficBlockDetail::Full,
        },
        flight_callsign: (scope.held & dif::HELD_CALLSIGN != 0).then_some(scope.flight_callsign),
        ground: match scope.ground {
            dif::GROUND_AIRBORNE => TrafficGround::Airborne,
            dif::GROUND_ON => TrafficGround::OnGround,
            dif::GROUND_UNKNOWN => TrafficGround::Unknown,
            _ => TrafficGround::NotReported,
        },
        flight_plan_in_doubt: scope.held & dif::HELD_PLAN_DOUBT != 0,
        // The position doubt is the frame's doubt bit; the claims byte carries the other marks.
        identity_claims: (scope.claims & !(MARK_POSITION_DOUBT | MARK_BLOCK_SUSPENDED))
            | if track.doubt & dif::DOUBT_POSITION != 0 {
                MARK_POSITION_DOUBT
            } else {
                0
            }
            | if track.doubt & dif::DOUBT_BLOCK_SUSPENDED != 0 {
                MARK_BLOCK_SUSPENDED
            } else {
                0
            },
        assigned_ft: (scope.held & dif::HELD_ASSIGNED != 0).then_some(scope.assigned_ft),
        interim_ft: (scope.held & dif::HELD_INTERIM != 0).then_some(scope.interim_ft),
        owner_unit: (scope.held & dif::HELD_OWNER != 0).then_some(scope.owner),
    }
}

/// The marker state of a terrain alert, from the mark the engine states for its aircraft.
fn marker_state(state: u8) -> MarkerState {
    match state {
        dif::MARK_CAUTION => MarkerState::Caution,
        dif::MARK_WARNING => MarkerState::Warning,
        _ => MarkerState::ProtectionLost,
    }
}

/// The tag drawn at the connector of a conflict alert of the grade the engine states: `CA`, `CA!`
/// or `CA!!`; a grade it does not state is the least.
/// The tag of a mode C intruder pair, at its connector and in the list. Our own short text: the
/// ERAM and STARS references name no text for it that this display could check.
const MCI_TAG: &str = "MCI";

fn tag_of(grade: u8) -> &'static str {
    match grade {
        3 => "CA!!",
        2 => "CA!",
        _ => "CA",
    }
}

/// The position of a track of the frame, as latitude and longitude. The first reports of aircraft
/// the tracker has not confirmed are not tracks.
fn position_of(frame: &dif::PresentationFrame, key: u32) -> Option<(i32, i32)> {
    frame
        .tracks
        .iter()
        .find(|t| t.key == key && t.doubt & dif::DOUBT_FIRST_REPORT == 0)
        .map(|t| (t.lat_e7, t.lon_e7))
}

fn alerts_of<'a>(
    frame: &'a dif::PresentationFrame,
    net: u8,
) -> impl Iterator<Item = (usize, &'a dif::AlertRecord)> + 'a {
    frame
        .alerts
        .iter()
        .enumerate()
        .filter(move |(_, a)| a.net == net)
}

// ---- the base ----

/// The banner line a status of `kind` is drawn as, `None` for a kind the banner does not draw.
/// The one table of them: the report reads it too.
pub(crate) const fn banner_line(kind: u8) -> Option<PictureLineKind> {
    Some(match kind {
        dif::STATUS_FROZEN => PictureLineKind::Frozen,
        dif::STATUS_TIME_INCONSISTENT => PictureLineKind::TimeInconsistent,
        dif::STATUS_RECORD_INCOMPLETE => PictureLineKind::Record,
        dif::STATUS_NET => PictureLineKind::Net,
        dif::STATUS_NET_ALSO => PictureLineKind::NetAlso,
        dif::STATUS_PROBE_DEGRADED => PictureLineKind::ProbeDegraded,
        dif::STATUS_PROBE_SUA => PictureLineKind::ProbeSua,
        dif::STATUS_FEED
        | dif::STATUS_FLIGHT_DATA_LOST
        | dif::STATUS_BACKUP_TRACKING
        | dif::STATUS_HOST_FAULT
        | dif::STATUS_SHED
        | dif::STATUS_TRAINING
        | dif::STATUS_EMERGENCY_NOT_PASSED
        | dif::STATUS_EMERGENCY_CHECK
        | dif::STATUS_NEIGHBOUR_NOTICE
        | dif::STATUS_SOURCE => PictureLineKind::Feed,
        dif::STATUS_DISPLAY_NOT_PRESENTING | dif::STATUS_REQUIRED_NOT_PRESENTED => {
            PictureLineKind::NotPresenting
        }
        // The track-loss row leads with it, as it does with the other records not on the chain.
        dif::STATUS_ENTRY_NOT_AUDITED => return None,
        // The engine's text of a kind this display does not know is drawn, not dropped.
        k if crate::report::unknown_kind(k) => PictureLineKind::Feed,
        _ => return None,
    })
}

/// The lines of the banner, how many there are, and the `NOT PROVIDED` status with the number of
/// functions it names.
type Banner<'a> = (
    [PictureLine<'a>; MAX_BANNER_LINES],
    usize,
    Option<(&'a str, u32)>,
);

/// The banner lines the engine published, in its ranking, how many there are, and the `NOT
/// PROVIDED` status with the number of functions it names.
fn banner_lines(frame: &dif::PresentationFrame) -> Banner<'_> {
    let mut lines = [PictureLine {
        text: "",
        kind: PictureLineKind::Frozen,
    }; MAX_BANNER_LINES];
    let mut line_count = 0usize;
    let mut not_provided = None;
    for status in &frame.statuses {
        if status.kind == dif::STATUS_NOT_PROVIDED {
            not_provided = Some((status.text.as_str(), status.subject.count_ones()));
            continue;
        }
        let Some(kind) = banner_line(status.kind) else {
            continue;
        };
        if let Some(slot) = lines.get_mut(line_count) {
            *slot = PictureLine {
                text: status.text.as_str(),
                kind,
            };
            line_count += 1;
        }
    }
    (lines, line_count, not_provided)
}

/// The banner lines, and after them the line the display itself has to say, if the banner has
/// room.
fn and_said<'a>(banner: Banner<'a>, said: Option<&'a str>) -> Banner<'a> {
    let (mut lines, mut count, not_provided) = banner;
    if let (Some(text), Some(slot)) = (said, lines.get_mut(count)) {
        *slot = PictureLine {
            text,
            kind: PictureLineKind::Feed,
        };
        count += 1;
    }
    (lines, count, not_provided)
}

/// Orders the tracks that carry a target, takes the block policy of each, places the targets on
/// this display's map and sets the marks the display itself sets on them. Whether the engine gave
/// policies at all, and what became of the placing.
fn place_targets(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
) -> (bool, ConvertStats) {
    // The tracks that carry a target, in address order, and the policy of each.
    scratch.order.clear();
    scratch.order.extend(
        frame
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| scope_of(t).is_some())
            .filter_map(|(at, _)| u32::try_from(at).ok()),
    );
    if !scratch
        .order
        .is_sorted_by_key(|&at| frame.tracks.get(at as usize).map_or(0, |t| t.key))
    {
        scratch
            .order
            .sort_by_key(|&at| frame.tracks.get(at as usize).map_or(0, |t| t.key));
    }
    scratch.policies.clear();
    for &at in &scratch.order {
        if let Some((track, scope)) = frame
            .tracks
            .get(at as usize)
            .and_then(|t| scope_of(t).map(|s| (t, s)))
        {
            scratch.policies.push(policy_of(track, scope));
        }
    }

    // A full block with no callsign held is no policy at all: the engine published none (a block
    // policy of the display is bound to a flight). Then the display holds none either.
    let policies_given = !scratch
        .policies
        .iter()
        .any(|p| p.detail == TrafficBlockDetail::Full && p.flight_callsign.is_none());
    if !policies_given {
        scratch.policies.clear();
    }

    // The coast list the engine published.
    scope.coast_omitted = coast_from(scope, frame);

    // Places the targets on this display's map.
    targets_clear(&mut scope.set);
    let mut placed = oa_display::core::place::PlaceStats::default();
    for target in scratch
        .order
        .iter()
        .filter_map(|&at| frame.tracks.get(at as usize))
        .filter_map(|t| target_of(frame, t))
    {
        oa_display::core::place::target_place(
            &mut scope.set,
            &scope.view.proj,
            &target,
            &mut placed,
        );
    }
    oa_display::core::place::targets_place_seal(&mut scope.set, &scope.view.proj);
    for flag in [T_CA_INHIBITED, T_R95_CLAMPED] {
        scratch.marked.clear();
        scratch.marked.extend(
            scratch
                .order
                .iter()
                .filter_map(|&at| frame.tracks.get(at as usize))
                .filter(|t| scope_of(t).is_some_and(|s| s.flags & flag != 0))
                .map(|t| t.key),
        );
        if !scratch.marked.is_empty() {
            oa_display::core::traffic::targets_mark(&mut scope.set, &scratch.marked, flag);
        }
    }
    let convert = ConvertStats {
        added: placed.added,
        off_map: placed.off_map,
        invalid_position: placed.invalid_position,
        unprojectable: placed.unprojectable,
        ..ConvertStats::default()
    };
    (policies_given, convert)
}

/// The inhibition areas the engine published, as outlines with their labels, and how many there
/// are. Their vertices are gathered into `vertices`.
fn inhibit_areas<'a>(
    vertices: &'a mut Vec<(i32, i32)>,
    frame: &'a dif::PresentationFrame,
) -> ([PictureInhibit<'a>; dif::INHIBIT_AREAS_MAX], usize) {
    vertices.clear();
    let mut spans = [(0usize, 0usize); dif::INHIBIT_AREAS_MAX];
    let area_count = frame.inhibits.len().min(spans.len());
    for (area, span) in frame.inhibits.iter().zip(spans.iter_mut()) {
        let first = vertices.len();
        let from = usize::try_from(area.first_vertex).unwrap_or(usize::MAX);
        let points = from
            .checked_add(usize::from(area.vertex_count))
            .and_then(|end| frame.inhibit_points.get(from..end))
            .unwrap_or(&[]);
        vertices.extend(points.iter().map(|p| (p.lat_e7, p.lon_e7)));
        *span = (first, vertices.len());
    }
    let vertices: &'a Vec<(i32, i32)> = vertices;
    let mut areas = [PictureInhibit {
        vertices: &[],
        label: "",
    }; dif::INHIBIT_AREAS_MAX];
    for ((area, span), slot) in frame.inhibits.iter().zip(&spans).zip(areas.iter_mut()) {
        *slot = PictureInhibit {
            vertices: vertices.get(span.0..span.1).unwrap_or(&[]),
            label: area.label.as_str(),
        };
    }
    (areas, area_count)
}

/// The marks the blocks carry, when there are any.
fn marks_of(scene: &SceneMarks, time_ns: i64) -> Option<oa_display::core::traffic::BlockMarks<'_>> {
    (!scene.alerts.is_empty()
        || !scene.assigned.is_empty()
        || !scene.ownership.is_empty()
        || !scene.pointouts.is_empty()
        || !scene.emergencies.is_empty())
    .then(|| oa_display::core::traffic::BlockMarks {
        alerts: &scene.alerts,
        assigned: &scene.assigned,
        ownership: &scene.ownership,
        pointouts: &scene.pointouts,
        emergencies: &scene.emergencies,
        // The session has no acknowledge input: a tag flashes with the frame time for as long as
        // its alert is open. The altitude tag is solid (acknowledged).
        flash: flash_at(flash_clock_ns(time_ns)),
        ..oa_display::core::traffic::BlockMarks::default()
    })
}

/// The first reports of aircraft the tracker has not confirmed, at the places the frame gives.
fn draw_first_reports(scope: &mut Replay, frame: &dif::PresentationFrame) -> Result<u32, String> {
    append_first_reports_at(
        &mut scope.list,
        &scope.view.proj,
        frame
            .tracks
            .iter()
            .filter(|t| t.doubt & dif::DOUBT_FIRST_REPORT != 0)
            .map(|t| (t.lat_e7, t.lon_e7)),
    )
}

/// One pass of the data block declutter over the targets drawn; the second pass keeps clear of the
/// text appended after the first. Returns the map labels yielded.
fn declutter_pass(
    scope: &mut Replay,
    symbol_only: &[u32],
    (blocks, counts, grid): (&mut Vec<BlockGroup>, &mut BlockCounts, &mut BlockGrid),
    obstacle_start: Option<usize>,
    obstacle_rects: std::ops::Range<usize>,
) -> Result<usize, String> {
    let mark = crate::stage_clock::enter(crate::stage_clock::Stage::Declutter);
    let yielded = declutter_blocks(
        &mut scope.list,
        &BlockPass {
            projection: &scope.view.proj,
            targets: &targets_columns(&scope.set),
            symbol_only,
            spans: &scope.spans,
            obstacle_start,
            obstacle_rects,
            keep_out: scope.furniture_rows,
        },
        blocks,
        counts,
        grid,
    );
    crate::stage_clock::leave(mark);
    yielded
}

/// Notes in `scratch` the sectors this position holds, as `frame` states them.
fn note_held_sectors(scratch: &mut DisplayScratch, frame: &dif::PresentationFrame) {
    scratch.held.clear();
    scratch.held_known = frame
        .overlays
        .iter()
        .any(|o| o.kind == dif::OVERLAY_SECTORS_KNOWN);
    scratch.held.extend(
        frame
            .overlays
            .iter()
            .filter(|o| o.kind == dif::OVERLAY_HELD_SECTOR)
            .map(|o| o.id),
    );
}

/// Draws the base of the scope from `frame`: the map, the targets and their blocks, the alert marks,
/// the conflict connectors and lists, the terrain markers and list, the safety layer, the data age,
/// the coast list and the first reports; leaves the list as the controls pass starts from it.
/// An `Err` is an alarm, as for the safety layer.
pub fn draw_base(parts: DisplayParts<'_>, frame: &dif::PresentationFrame) -> Result<Drawn, String> {
    let DisplayParts {
        scope,
        traffic_blocks,
        symbol_only_targets,
        block_grid,
        overlay_base,
        priority_text_start,
        map_labels_yielded,
        data_blocks_not_placed,
        data_blocks_decluttered,
        first_reports_shown,
        scene,
        scratch,
        sizes,
        scope_unit,
        msaw_marker_budget,
    } = parts;
    let facts = frame.facts.ok_or("the frame carries no picture facts")?;
    let time_ns = frame.header.engine_time_ns;
    let include_surveillance = facts.flags & dif::FACT_SURVEILLANCE != 0;

    let (policies_given, convert) = place_targets(scope, scratch, frame);

    scratch.crda_notice = None;
    scratch.wake_notice = None;
    // What the report says of this draw is what this draw placed.
    scratch.pairs.clear();
    scratch.terrain.clear();
    scratch.final_drawn = false;
    scratch.final_budget = 0;
    scratch.ghosts_drawn = 0;
    scratch.cues_drawn = 0;
    scratch.loss_row.clear();
    scratch.aural_shown.clear();
    // The sectors this position holds, and the status line of the ownership the picture is finished
    // with.
    note_held_sectors(scratch, frame);
    let ownership = crate::controls::base_ownership(frame);

    // The marks the blocks carry.
    scene_from(scene, scratch, frame, include_surveillance, scope_unit);
    let marks = marks_of(scene, time_ns);

    // The safety layer the engine published: the banner lines in its ranking and the areas.
    let unstated = crate::source_marks::unstated_line(frame);
    let (lines, line_count, not_provided) = and_said(banner_lines(frame), unstated.as_deref());
    let (areas, area_count) = inhibit_areas(&mut scratch.vertices, frame);
    let inputs = PictureInputs {
        lines: lines.get(..line_count).unwrap_or(&[]),
        not_provided,
        inhibits: areas.get(..area_count).unwrap_or(&[]),
        policy: policies_given.then_some(&scratch.policies[..]),
        ownership: ownership.as_ref(),
    };
    let info = replay_build_published(scope, &convert, time_ns, STAMP, &inputs, marks.as_ref())
        .map_err(err)?;
    // The weather under everything (OA-DSP-190); nothing when the display was given no room. Its
    // words come with the other priority text, below.
    crate::controls::append_weather(scope, scratch, frame);
    // Tracking has failed (OA-DSP-146): the targets are the raw reports, bare, and the notice and
    // the age of the newest report, which the engine states, stand at the top of the map.
    let raw_picture = facts.flags & dif::FACT_RAW_PICTURE != 0;
    if raw_picture {
        raw_failure_notice(scope, frame)?;
    }
    let safety_stats = checked_scope_info(&info, raw_picture)?;
    let displayed = targets_columns(&scope.set);
    symbol_only_targets.clear();
    symbol_only_targets.extend(blockless_targets(
        &displayed,
        policies_given.then_some(&scratch.policies[..]),
    ));
    traffic_blocks.clear();
    let mut counts = BlockCounts::default();
    let mut map_labels_yielded_now = declutter_pass(
        scope,
        symbol_only_targets,
        (traffic_blocks, &mut counts, block_grid),
        None,
        0..0,
    )?;

    let overlays_mark = crate::stage_clock::enter(crate::stage_clock::Stage::ScopeOverlays);
    let appended_text_start = scope.list.texts.x.len();
    let ca_overlay = draw_conflicts(scope, scratch, frame, sizes, include_surveillance)?;
    // The data time and its age against the session clock, whether or not surveillance is shown.
    oa_display::core::safety::build_data_age_with(
        &mut scope.list,
        &scope.view.proj,
        (facts.newest_track_ns != dif::NO_TRACK_TIME).then_some(facts.newest_track_ns),
        time_ns,
        facts.frozen_limit_ns,
        true,
        sizes,
    )
    .map_err(err)?;
    // The weather's legend and age row: priority text, so a data block keeps clear of it and it
    // does not yield as a map label does (OA-DSP-189).
    crate::controls::append_weather_notice(scope, scratch);
    // The bounded post-placement window covers CA labels, status lines, and alert markers.
    *priority_text_start = Some(appended_text_start);
    push_status_band_into(&mut scope.list, &scope.view.proj, sizes)?;
    let msaw_markers = draw_terrain(
        scope,
        scratch,
        frame,
        &facts,
        include_surveillance,
        msaw_marker_budget,
        sizes,
    )?;
    // Priority text too: a data block keeps clear of the word of a flight that is not ours.
    crate::source_marks::append(&mut scope.list, &scope.view.proj, sizes, frame)?;
    crate::stage_clock::leave(overlays_mark);

    let second_yield = declutter_pass(
        scope,
        symbol_only_targets,
        (traffic_blocks, &mut counts, block_grid),
        Some(appended_text_start),
        scratch.wx_legend.clone(),
    );
    let scope_tail_mark = crate::stage_clock::enter(crate::stage_clock::Stage::ScopeTail);
    map_labels_yielded_now = map_labels_yielded_now
        .checked_add(second_yield?)
        .ok_or("map label yield count overflow")?;
    map_labels_yielded_now = map_labels_yielded_now
        .checked_add(yield_map_labels_against_appended_text(
            &mut scope.list,
            appended_text_start,
            &mut block_grid.spare_map_rows,
        )?)
        .ok_or("map label yield count overflow")?;
    *map_labels_yielded = map_labels_yielded_now;
    *data_blocks_not_placed = counts.not_placed;
    *data_blocks_decluttered = counts.decluttered;
    if include_surveillance && facts.flags & dif::FACT_FIRST_REPORTS != 0 {
        *first_reports_shown = draw_first_reports(scope, frame)?;
    }
    *overlay_base = Some(capture_overlay_base(&scope.list)?);
    // After the base is taken: the present-controls pass cuts back to it and marks again.
    append_unplaced_marks(&mut scope.list, &counts)?;
    keep_marks(&mut counts, block_grid);
    // Last on the scope, so `ISR` covers nothing and moves nothing (OA-DSP-181).
    crate::isr::append_isr(scope, scratch.wx_legend.clone())?;
    // The strip's notices, after the base is taken: the controls redraw writes them again.
    let isr_not_shown = scope.spans.isr_not_shown();
    crate::controls::append_strip_notices(
        scope,
        scratch,
        sizes,
        frame,
        crate::controls::BlockNotices {
            not_placed: counts.not_placed,
            decluttered: counts.decluttered,
            isr_not_shown,
        },
    )?;
    crate::stage_clock::leave(scope_tail_mark);
    Ok(Drawn {
        ca_overlay,
        safety_stats,
        msaw_markers,
        traffic_stats: info.traffic,
        displayed: info.convert.added,
        off_map: info.convert.off_map,
    })
}

/// The two lines of the tracking-failure notice, from the statuses the engine published for it.
fn raw_failure_notice(scope: &mut Replay, frame: &dif::PresentationFrame) -> Result<(), String> {
    let line = |subject: u8| {
        frame
            .statuses
            .iter()
            .find(|s| s.kind == dif::STATUS_RAW_FALLBACK && s.subject == subject)
            .map(|s| s.text.as_str())
    };
    let (Some(banner), Some(age)) = (line(0), line(1)) else {
        return Err("the raw picture has no notice in the frame".into());
    };
    oa_scope_core::frame::replay_raw_failure_banner(scope, banner, age).map_err(err)
}

/// Fills the coast list of the replay from the rows the engine published (list 7); returns the
/// count the engine's list had no room for. Nothing when the replay draws no furniture.
fn coast_from(scope: &mut Replay, frame: &dif::PresentationFrame) -> u32 {
    scope.coast.clear();
    if !scope.furniture {
        return 0;
    }
    let mut omitted = 0u32;
    for row in frame.lists.iter().filter(|r| r.list == dif::LIST_COAST) {
        match row.state {
            1 | 2 => scope.coast.push(oa_display::core::coast_list::CoastEntry {
                callsign: row.ident,
                addr: u32::try_from(row.number).unwrap_or(0),
                callsign_conflict: row.state == 2,
                age_s: (row.time_ns >= 0)
                    .then(|| u32::try_from(row.time_ns / 1_000_000_000).unwrap_or(u32::MAX)),
            }),
            3 => omitted = u32::try_from(row.number).unwrap_or(0),
            _ => {}
        }
    }
    omitted
}

/// The tags the blocks carry, from the alerts, the policies and the point-outs of the frame.
fn scene_from(
    scene: &mut SceneMarks,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
    include_surveillance: bool,
    scope_unit: Option<[u8; 8]>,
) {
    let held = scratch.held_known.then_some(scratch.held.as_slice());
    if !include_surveillance {
        scene.alerts.clear();
        scene.assigned.clear();
        scene.ownership.clear();
        scene.pointouts.clear();
        scene.emergencies.clear();
        return;
    }
    let conflicts = alerts_of(frame, dif::NET_CONFLICT_ALERT)
        .filter(|(_, a)| a.ack != dif::ACK_SUPPRESSED)
        .flat_map(|(_, a)| [(a.key_a, a.grade), (a.key_b, a.grade)]);
    let terrain = alerts_of(frame, dif::NET_TERRAIN).map(|(_, a)| a.key_a);
    // The tags that follow `CA` and `LA` on a block: the level bust, the route and the special use
    // airspace alerts, each on the aircraft it is about.
    let deviations = alerts_of(frame, dif::NET_LEVEL_BUST)
        .map(|(_, a)| (a.key_a, dif::NET_LEVEL_BUST, a.ack))
        .chain(
            alerts_of(frame, dif::NET_ROUTE_CONFORMANCE)
                .map(|(_, a)| (a.key_a, dif::NET_ROUTE_CONFORMANCE, a.ack)),
        )
        .chain(
            alerts_of(frame, dif::NET_SPECIAL_USE_AIRSPACE)
                .map(|(_, a)| (a.key_a, dif::NET_SPECIAL_USE_AIRSPACE, a.ack)),
        )
        .map(|(address, net, ack)| {
            let state = if ack == dif::ACK_ACKNOWLEDGED {
                AlertState::Acknowledged
            } else {
                AlertState::Unacknowledged
            };
            let when = |wanted: u8| {
                if net == wanted {
                    state
                } else {
                    AlertState::None
                }
            };
            BlockAlertMark {
                address,
                conflict: AlertState::None,
                terrain: AlertState::None,
                altitude: when(dif::NET_LEVEL_BUST),
                route: when(dif::NET_ROUTE_CONFORMANCE),
                sua: when(dif::NET_SPECIAL_USE_AIRSPACE),
                conflict_grade: 0,
            }
        });
    scene_marks_from(
        scene,
        conflicts,
        terrain,
        deviations,
        &scratch.policies,
        scope_unit,
    );
    if let Some(held) = held {
        held_ownership_marks_into(&mut scene.ownership, held, &scratch.policies);
    }
    // The aircraft with a point-out open between this scope's position and another (OA-DSP-141),
    // from the frame's lists: the sending and the receiving position both see the tag.
    let ours = |unit: [u8; 8]| match held {
        Some(held) => held.contains(&unit),
        None => scope_unit == Some(unit),
    };
    scene.pointouts.clear();
    scene.pointouts.extend(
        frame
            .lists
            .iter()
            .filter(|r| r.list == dif::LIST_POINTOUT && (ours(r.ident) || ours(r.other)))
            .map(|r| BlockPointOut {
                address: u32::try_from(r.number).unwrap_or(0),
            }),
    );
    scene.pointouts.sort_unstable_by_key(|entry| entry.address);
    scene.pointouts.dedup_by_key(|entry| entry.address);
    // The emergency an ADS-B status or a controller's mark states, drawn as the word of its code
    // beside the aircraft whose own code does not (or does not so strongly) state it; the alert's
    // `key_b` is the one that stands.
    scene.emergencies.clear();
    scene.emergencies.extend(
        alerts_of(frame, dif::NET_EMERGENCY_CODE)
            .filter(|(_, a)| a.state & WORD_NOT_SQUAWKED != 0)
            .filter_map(|(_, a)| {
                let code = word_code(frame, a)?;
                oa_display::core::traffic::emergency_word(
                    code,
                    oa_display::core::traffic::IDENT_OBSERVED,
                )?;
                Some(oa_display::core::traffic::BlockEmergency {
                    address: if a.mark_a != 0 { a.mark_a } else { a.key_a },
                    code,
                })
            }),
    );
    one_word_each(&mut scene.emergencies);
}

/// One word for each aircraft, the one that says most, in whatever order the alerts came.
fn one_word_each(words: &mut Vec<oa_display::core::traffic::BlockEmergency>) {
    words.sort_unstable_by_key(|entry| (entry.address, word_rank(entry.code), entry.code));
    words.dedup_by_key(|entry| entry.address);
}

/// The order of two emergency words of one aircraft: both a general emergency and another, then
/// a general emergency, then the rest.
fn word_rank(code: u16) -> u8 {
    use oa_display::core::traffic::{
        SQUAWK_EMERGENCY, SQUAWK_GENERAL_AND_LINK, SQUAWK_GENERAL_AND_RADIO,
    };
    match code {
        SQUAWK_GENERAL_AND_RADIO | SQUAWK_GENERAL_AND_LINK => 0,
        SQUAWK_EMERGENCY => 1,
        _ => 2,
    }
}

/// The code whose word an emergency alert draws: its own, or, for a marked emergency of an
/// aircraft that also has a radio failure or a lost link, the word of both (OA-CA-096).
fn word_code(frame: &dif::PresentationFrame, a: &dif::AlertRecord) -> Option<u16> {
    use oa_display::core::traffic::{
        SQUAWK_EMERGENCY, SQUAWK_GENERAL_AND_LINK, SQUAWK_GENERAL_AND_RADIO, SQUAWK_RADIO_FAILURE,
        SQUAWK_UAS_LOST_LINK,
    };
    let code = u16::try_from(a.key_b).ok()?;
    if code != SQUAWK_EMERGENCY || a.state & dif::EMERGENCY_SOURCE_CONTROLLER == 0 {
        return Some(code);
    }
    let beside = |lost: u16| {
        alerts_of(frame, dif::NET_EMERGENCY_CODE)
            .any(|(_, other)| other.key_a == a.key_a && other.key_b == u32::from(lost))
    };
    Some(if beside(SQUAWK_RADIO_FAILURE) {
        SQUAWK_GENERAL_AND_RADIO
    } else if beside(SQUAWK_UAS_LOST_LINK) {
        SQUAWK_GENERAL_AND_LINK
    } else {
        code
    })
}

/// The sources of an emergency alert whose word the track's own code does not draw.
pub(crate) const WORD_NOT_SQUAWKED: u8 =
    dif::EMERGENCY_SOURCE_ADSB | dif::EMERGENCY_SOURCE_CONTROLLER;

// ---- the conflict alerts ----

/// The conflict connectors and labels, then the list of every pair: those drawn or not, and those
/// hidden by a suppression. A pair the display cannot draw (an aircraft with no position here, a
/// connector that misses the map) is listed before the pairs it ties with, and says why.
fn draw_conflicts(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
    sizes: &TextSizes,
    include_surveillance: bool,
) -> Result<Option<CaOverlayStats>, String> {
    if !include_surveillance {
        return Ok(None);
    }
    let proj = &scope.view.proj;
    let drawn_pairs = alerts_of(frame, dif::NET_CONFLICT_ALERT)
        .filter(|(_, a)| a.ack != dif::ACK_SUPPRESSED)
        .map(|(_, a)| CaPairDraw {
            addr_a: a.key_a,
            addr_b: a.key_b,
            doubt: a.doubt != 0,
            tag: tag_of(a.grade),
        });
    let count = alerts_of(frame, dif::NET_CONFLICT_ALERT)
        .filter(|(_, a)| a.ack != dif::ACK_SUPPRESSED)
        .count();
    let mut states = Vec::new();
    let stats = render_ca_pairs(
        &mut scope.list,
        proj,
        ExactIter::new(drawn_pairs, count),
        |address| position_of(frame, address).and_then(|(lat, lon)| project(proj, lat, lon)),
        &mut states,
        sizes,
    )?;
    // What became of each pair, in the order the engine published them.
    scratch.pairs.clear();
    let mut next = states.iter();
    for (at, alert) in alerts_of(frame, dif::NET_CONFLICT_ALERT) {
        let state = if alert.ack == dif::ACK_SUPPRESSED {
            CaPairState::Suppressed
        } else {
            next.next().copied().unwrap_or(CaPairState::NoPosition)
        };
        if let Ok(at) = u32::try_from(at) {
            scratch.pairs.push((at, state));
        }
    }
    let doubt_solid = {
        let doubted = scratch
            .pairs
            .iter()
            .filter(|(at, state)| {
                *state == CaPairState::Drawn
                    && frame.alerts.get(*at as usize).is_some_and(|a| a.doubt != 0)
            })
            .count();
        u32::try_from(doubted.saturating_sub(CA_DASHED_CONNECTORS))
            .map_err(|_| "CA doubt count overflow".to_owned())?
    };
    // Of pairs alike in the engine's order, the ones that cannot be seen come first. The engine
    // marks the runs (`tie`); within a run the order is otherwise the engine's.
    let mut start = 0;
    while start < scratch.pairs.len() {
        let mut end = start + 1;
        while scratch
            .pairs
            .get(end)
            .and_then(|(at, _)| frame.alerts.get(*at as usize))
            .is_some_and(|a| a.tie != 0)
        {
            end += 1;
        }
        if let Some(run) = scratch.pairs.get_mut(start..end) {
            // Stable: the pairs that cannot be drawn keep their order, then the drawn ones.
            run.sort_by_key(|(_, state)| matches!(state, CaPairState::Drawn));
        }
        start = end;
    }
    // The mode C intruder alerts follow the conflict pairs in the list, in their own order, each with
    // a connector tagged `MCI` the way a conflict pair has one (OA-DIF-015).
    let intruders = alerts_of(frame, dif::NET_MODE_C_INTRUDER)
        .filter(|(_, a)| a.ack != dif::ACK_SUPPRESSED)
        .map(|(_, a)| CaPairDraw {
            addr_a: a.key_a,
            addr_b: a.key_b,
            doubt: false,
            tag: MCI_TAG,
        });
    let intruder_count = alerts_of(frame, dif::NET_MODE_C_INTRUDER)
        .filter(|(_, a)| a.ack != dif::ACK_SUPPRESSED)
        .count();
    let mut intruder_states = Vec::new();
    render_ca_pairs(
        &mut scope.list,
        &scope.view.proj,
        ExactIter::new(intruders, intruder_count),
        |address| {
            position_of(frame, address).and_then(|(lat, lon)| project(&scope.view.proj, lat, lon))
        },
        &mut intruder_states,
        sizes,
    )?;
    let mut next = intruder_states.iter();
    for (at, alert) in alerts_of(frame, dif::NET_MODE_C_INTRUDER) {
        let state = if alert.ack == dif::ACK_SUPPRESSED {
            CaPairState::Suppressed
        } else {
            next.next().copied().unwrap_or(CaPairState::NoPosition)
        };
        if let Ok(at) = u32::try_from(at) {
            scratch.pairs.push((at, state));
        }
    }
    draw_ca_list(
        &mut scope.list,
        &scope.view.proj,
        &scratch.pairs,
        frame,
        doubt_solid,
        sizes,
    )?;
    Ok(Some(stats))
}

/// An iterator with the length it was told, for the connectors of the pairs that are drawn.
struct ExactIter<I> {
    inner: I,
    left: usize,
}

impl<I> ExactIter<I> {
    fn new(inner: I, left: usize) -> Self {
        Self { inner, left }
    }
}

impl<I: Iterator> Iterator for ExactIter<I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.inner.next();
        if item.is_some() {
            self.left = self.left.saturating_sub(1);
        }
        item
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl<I: Iterator> ExactSizeIterator for ExactIter<I> {}

/// What a list heading says of the `count` alerts it has no row for (`left_off`, their places in the
/// frame): ` (+<k> NOT LISTED)`, and how many of them are this position's when any is (OA-DSP-203).
fn not_listed_text(
    frame: &dif::PresentationFrame,
    count: u32,
    left_off: impl Iterator<Item = u32>,
) -> String {
    let alerts = left_off.filter_map(|at| frame.alerts.get(at as usize));
    match alerts.filter(|a| a.flags & dif::FLAG_POSITION != 0).count() {
        0 => format!(" (+{count} NOT LISTED)"),
        ours => format!(" (+{count} NOT LISTED, {ours} YOURS)"),
    }
}

/// The CA list: a heading `CA <n>` (n the total active pairs, drawn or not) and one row for each
/// pair, at the top right of the scope below the status band, in the engine's order with the pairs
/// that cannot be seen first within a run of equals. When the rows run out the heading says
/// `CA <n> (+<k> NOT LISTED)`. Nothing is drawn for no pairs.
pub fn draw_ca_list(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    pairs: &[(u32, CaPairState)],
    frame: &dif::PresentationFrame,
    doubt_solid: u32,
    sizes: &TextSizes,
) -> Result<(), String> {
    let pitch = alert_list_pitch(sizes.alert_list)?;
    let is_intruder = |at: u32| {
        frame
            .alerts
            .get(at as usize)
            .is_some_and(|a| a.net == dif::NET_MODE_C_INTRUDER)
    };
    let intruders = pairs.iter().filter(|(at, _)| is_intruder(*at)).count();
    let total =
        u32::try_from(pairs.len() - intruders).map_err(|_| "CA list pair count overflow")?;
    if pairs.is_empty() {
        return Ok(());
    }
    let listed = pairs.len().min(CA_LIST_ROWS);
    let not_listed = u32::try_from(pairs.len() - listed).map_err(|_| "CA list overflow")?;
    let mut heading = format!("CA {total}");
    if intruders > 0 {
        heading.push_str(&format!(" MCI {intruders}"));
    }
    if not_listed > 0 {
        let left_off = pairs.iter().skip(listed).map(|(at, _)| *at);
        heading.push_str(&not_listed_text(frame, not_listed, left_off));
    }
    let x = (i32::try_from(projection.width).map_err(|_| "scope width")? - CA_LIST_MARGIN_PX) * 16;
    let top = alert_list_band_top(projection, sizes)? + CA_LIST_MARGIN_PX;
    let note = (doubt_solid > 0).then(|| format!("CA DOUBT NOT DASHED {doubt_solid}"));
    let rows = pairs.iter().take(listed).map(|(at, state)| {
        let alert = frame.alerts.get(*at as usize);
        // The engine's row for a conflict pair; a mode C intruder pair is written here, from the
        // two addresses, since the frame carries no row for it.
        let text = match alert {
            Some(a) if a.net == dif::NET_MODE_C_INTRUDER => {
                let held = if a.ack == dif::ACK_SUPPRESSED {
                    " SUPPRESSED"
                } else {
                    ""
                };
                format!("{MCI_TAG} {:06X} {:06X}{held}", a.key_a, a.key_b)
            }
            Some(a) => a.text.as_str().to_owned(),
            None => String::new(),
        };
        let tag = match state {
            // The text of a suppressed pair says so.
            CaPairState::Drawn | CaPairState::Suppressed => "",
            CaPairState::OffMap => " OFF MAP",
            CaPairState::NoPosition => " NO POSITION",
        };
        format!("{text}{tag}")
    });
    for (row, text) in std::iter::once(heading).chain(note).chain(rows).enumerate() {
        let y = top + i32::try_from(row).map_err(|_| "CA list row")? * pitch;
        oa_display::core::list::push_text(
            list,
            (x, y * 16),
            sizes.alert_list,
            oa_display::core::list::ALIGN_RIGHT,
            oa_display::core::palette::ALERT,
            CA_LABEL_LAYER,
            &text,
        )
        .map_err(err)?;
    }
    Ok(())
}

// ---- the terrain alerts ----

/// What the terrain list shows of one alert, and where its marker stands on this display.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    OnMap,
    OffMap,
    NoPosition,
}

/// The terrain markers and the terrain list. `None` unless the engine publishes the terrain net.
fn draw_terrain(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
    facts: &dif::PictureFacts,
    include_surveillance: bool,
    budget: usize,
    sizes: &TextSizes,
) -> Result<Option<MarkerStats>, String> {
    if !include_surveillance || facts.flags & dif::FACT_TERRAIN == 0 {
        return Ok(None);
    }
    let proj = &scope.view.proj;
    let mut markers: Vec<(AlertMarker, bool)> = Vec::new();
    let mut entries: Vec<(u32, Place)> = Vec::new();
    for (at, alert) in alerts_of(frame, dif::NET_TERRAIN) {
        let position = position_of(frame, alert.key_a);
        let place = match position {
            None => Place::NoPosition,
            Some((lat, lon)) if marker_on_map(proj, lat, lon) => Place::OnMap,
            Some(_) => Place::OffMap,
        };
        markers.push((
            AlertMarker {
                address: alert.key_a,
                lat_e7: position.map_or(NO_POSITION_E7, |p| p.0),
                lon_e7: position.map_or(NO_POSITION_E7, |p| p.1),
                state: marker_state(alert.state),
                position_known: u8::from(position.is_some()),
                reserved: [0; 2],
            },
            alert.doubt != 0,
        ));
        entries.push((u32::try_from(at).map_err(|_| "terrain alert index")?, place));
    }
    // Stable: warnings and protection losses before cautions, each tier in the engine's order.
    entries.sort_by_key(|(at, _)| {
        frame
            .alerts
            .get(*at as usize)
            .is_some_and(|a| a.state == dif::MARK_CAUTION)
    });
    markers.sort_by_key(|(marker, _)| marker.address);
    let (markers, doubts): (Vec<_>, Vec<_>) = markers.into_iter().unzip();
    let stats = oa_display::core::alert_markers::append_alert_markers_with_doubt_with(
        &mut scope.list,
        proj,
        &markers,
        &doubts,
        budget,
        oa_display::core::alert_markers::ProducerRefusalCounts {
            caution: u64::from(facts.terrain_refused_caution),
            warning: u64::from(facts.terrain_refused_warning),
        },
        sizes,
    )
    .map_err(err)?;
    draw_terrain_list(&mut scope.list, proj, &entries, frame, sizes)?;
    scratch.terrain.clear();
    scratch.terrain.extend(
        entries
            .iter()
            .enumerate()
            .map(|(rank, (at, place))| (*at, rank < MSAW_LIST_ROWS, *place == Place::OnMap)),
    );
    Ok(Some(stats))
}

/// The terrain list, at the top left of the scope below the status band: a heading `LA <n>` and one
/// row for each of `entries` (indexes of the frame's alerts), in the order given: the rows left off
/// when they run out (`LA <n> (+<k> NOT LISTED)`) are the least severe alerts.
pub fn draw_terrain_list(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    entries: &[(u32, Place)],
    frame: &dif::PresentationFrame,
    sizes: &TextSizes,
) -> Result<(), String> {
    let pitch = alert_list_pitch(sizes.alert_list)?;
    let total = u32::try_from(entries.len()).map_err(|_| "MSAW list alert count overflow")?;
    if entries.is_empty() {
        return Ok(());
    }
    let listed = entries.len().min(MSAW_LIST_ROWS);
    let not_listed = u32::try_from(entries.len() - listed).map_err(|_| "MSAW list overflow")?;
    let heading = if not_listed == 0 {
        format!("LA {total}")
    } else {
        let left_off = entries.iter().skip(listed).map(|(at, _)| *at);
        format!("LA {total}{}", not_listed_text(frame, not_listed, left_off))
    };
    let x = CA_LIST_MARGIN_PX * 16;
    let top = alert_list_band_top(projection, sizes)? + CA_LIST_MARGIN_PX;
    let rows = entries.iter().take(listed).map(|(at, place)| {
        let tag = match place {
            Place::OnMap => "",
            Place::OffMap => " OFF MAP",
            Place::NoPosition => " NO POSITION",
        };
        let text = frame
            .alerts
            .get(*at as usize)
            .map_or("", |a| a.text.as_str());
        format!("{text}{tag}")
    });
    for (row, text) in std::iter::once(heading).chain(rows).enumerate() {
        let y = top + i32::try_from(row).map_err(|_| "MSAW list row")? * pitch;
        oa_display::core::list::push_text(
            list,
            (x, y * 16),
            sizes.alert_list,
            oa_display::core::list::ALIGN_LEFT,
            oa_display::core::palette::ALERT,
            CA_LABEL_LAYER,
            &text,
        )
        .map_err(err)?;
    }
    Ok(())
}

#[cfg(test)]
mod word_tests {
    // Derivation: an aircraft with a general emergency and a radio failure, its two words given
    // either way round: the word of both is the one kept.
    // REQ: OA-CA-096
    #[test]
    fn of_two_words_for_one_aircraft_the_word_of_both_is_kept() {
        use oa_display::core::traffic::{
            BlockEmergency, SQUAWK_GENERAL_AND_RADIO, SQUAWK_RADIO_FAILURE,
        };
        let word = |code| BlockEmergency { address: 1, code };
        for codes in [
            [SQUAWK_RADIO_FAILURE, SQUAWK_GENERAL_AND_RADIO],
            [SQUAWK_GENERAL_AND_RADIO, SQUAWK_RADIO_FAILURE],
        ] {
            let mut words = codes.map(word).to_vec();
            super::one_word_each(&mut words);
            let kept: Vec<u16> = words.iter().map(|w| w.code).collect();
            assert_eq!(kept, [SQUAWK_GENERAL_AND_RADIO]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-DIF-015
    #[test]
    fn the_text_of_a_status_kind_the_display_does_not_know_is_a_banner_line() {
        let mut frame = dif::PresentationFrame::default();
        for (kind, text) in [
            (dif::STATUS_NEIGHBOUR_NOTICE, "HANDOFF NOTICE"),
            (dif::STATUS_SOURCE + 1, "ONE KIND NEWER"),
            (dif::STATUS_MODE, "MODE"),
            (u8::MAX, "SOMETHING NEW"),
        ] {
            let mut status = dif::StatusRecord {
                kind,
                ..dif::StatusRecord::default()
            };
            status.text.set(text);
            frame.statuses.push(status);
        }
        let (lines, count, _) = banner_lines(&frame);
        let drawn: Vec<&str> = lines.iter().take(count).map(|l| l.text).collect();
        assert_eq!(drawn, ["HANDOFF NOTICE", "ONE KIND NEWER", "SOMETHING NEW"]);
    }

    // Mutation killed: take the lost-link status for one the display does not know, which would
    // add a banner line that hides a lost radar in the two-row banner.
    // REQ: OA-DSP-197
    #[test]
    fn a_lost_link_takes_no_banner_line() {
        let mut frame = dif::PresentationFrame::default();
        let mut status = dif::StatusRecord {
            kind: dif::STATUS_LINK_LOST,
            ..dif::StatusRecord::default()
        };
        status.text.set("LINK ZKC LOST");
        frame.statuses.push(status);
        assert_eq!(banner_lines(&frame).1, 0);
    }
}
