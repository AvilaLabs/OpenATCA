//! Offline regional surveillance composition (**shell**, B1/B3/C6). Real tracker output at
//! the issue tick feeds both conflict alert and scope; intended routes never suppress CA.

use crate::block_grid::{
    BlockGrid, PlaceMask, BLOCK_GRID_TEXT_ENTRIES, BLOCK_KIND_LABEL, BLOCK_KIND_LEADER,
    BLOCK_KIND_PLACED, BLOCK_KIND_PRIORITY, BLOCK_KIND_SYMBOL,
};
use crate::block_marks::{
    flash_clock_ns, held_ownership_marks_into, pointout_marks_into, scene_marks_into, SceneMarks,
};
use crate::input::{EventKind, NormalizedEvent, SourceKind};
use crate::raw_fallback::{Offer, RawFrameStats};
use crate::stage_clock::{self, Stage};
use crate::track_counts::{
    alert_track_lost_text, tracker_stats_delta, tracks_not_shown_text, LostAlertTrack,
    TrackLossFrame, TrackLossState,
};
use oa_airspace::core::model::Model;
use oa_ca::{
    alert_log_clear, alert_log_new, ca_cycle_with_inhibits, ca_new, ca_open, ca_preset_apply,
    event_log_clear, event_log_new, Area, CaConfig, CaPreset, CaTrack, Volume, F_COAST,
    F_IDENTITY_UNCONFIRMED, F_UNCERTAIN, MAX_VOLUMES,
};
use oa_display::core::font::{self, TextBounds};
use oa_display::core::list::DisplayList;
use oa_display::core::ownership::{
    build_ownership_line_with, ownership_line_fits_with, OwnershipLine, OwnershipStatus,
};
use oa_display::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_display::core::project::{project, Projection};
use oa_display::core::raster::frame_digest_with;
use oa_display::core::safety::{FeedState, FeedStatus, SafetyStats};
use oa_display::core::scene::{LAYER_ARTCC_HIGH, LAYER_TEXT, LEGEND_STRIP_PX};
use oa_display::core::traffic::{
    block_span, doubt_tags_present, flash_at, is_tag_line, policy_flags, targets_columns,
    AlertState, BlockAlertMark, BlockMarks, BlockSpans, TrafficGround, TrafficStyle, DEFAULT_STYLE,
    LAYER_BLOCK, LAYER_EMERGENCY, MAX_BLOCK_LINES,
};
use oa_safety::inhibit::{inhibits_new, InhibitTable};
use oa_safety::net::{state_report, state_table_new, NetId, NetReport, Reason, StateTable};
use oa_scope_replay::frame::{
    replay_build_prepared, replay_new_with_top_inset, replay_prepare, Replay, ReplayConfig,
    ReplaySafety,
};
use oa_scope_replay::rows::{Callsigns, RowStore, DEFAULT_CONVERT};
use oa_scope_replay::store::{
    callsigns_remove, callsigns_set, store_add_output, store_drop_unused, store_finish, store_reset,
};
use oa_track::params::RATE_KNOWN_MAX_STD_FPS;
use oa_track::{
    output_clear, output_new, r95_m_of, tracker_advance, tracker_config, tracker_counts,
    tracker_last_update_ns, tracker_live_iter, tracker_new, tracker_newest_update_ns,
    tracker_set_expected_interval, tracker_stats, tracker_update, Measurement, OutRow, TrackOutput,
    Tracker, TrackerStats, DEFAULT_CONFIG, M_HAS_VEL, M_LOW_QUALITY, NONE_I32, NO_IDENT, O_COAST,
    O_HAS_ALT, O_IDENTITY_UNCONFIRMED, O_LOW_QUALITY, O_UNCERTAIN,
};
use oa_track_core::alt_conform::{altitude_conform, AltConformMem};
use std::collections::BTreeMap;

mod key_rename;
pub use key_rename::KeyRename;
pub mod tag_audit;

/// The largest aircraft key: 24 address bits plus the non-ICAO bit 24 (`oa_adsb::NON_ICAO`). An
/// anonymous address is tracked under its own key, never equal to an ICAO address.
const MAX_AIRCRAFT_ADDRESS: u32 = oa_track::MAX_AIRCRAFT_ADDRESS;

// The three constants the input crate shares with the surveillance code live there; same values.
pub use oa_regional_input::limits::{MAX_FRAMES, MAX_FRAME_GAP_NS, SECOND_NS};

/// A ground report expires to GROUND_UNKNOWN this long after its source time, ns: ON_GROUND rests
/// on one `"ground"` altitude string, so it is not held without a fresh report.
pub const GROUND_EXPIRY_NS: i64 = 15 * SECOND_NS;
/// Research envelope: 32 simultaneous aircraft and 512 frames, rather than a facility claim.
pub const MAX_TRACKS: usize = 32;
/// Hard offline diagnostic limit; unlike the default profile this counter does not retain frames.
pub const MAX_OFFLINE_FRAMES: usize = 20_000_000;
pub const MAX_OFFLINE_BARO_EVIDENCE: usize = 1_000_000;
pub const MAX_OFFLINE_CA_WORK_PER_FRAME: u64 = 8_388_608;
/// Largest simultaneous-track capacity of any offline profile (CAP gate J1c asks for 10,000; this is
/// 1.23 times that, so a full 10,000 leaves room for tentative tracks and a late drop).
pub const MAX_OFFLINE_TRACKS: usize = 12_288;
/// Every pair of [`MAX_OFFLINE_TRACKS`] (75,491,328): the ceiling of the candidate-pair table of any
/// profile. A profile sizes its own table with [`candidate_capacity`], which is never above this.
pub const MAX_OFFLINE_CANDIDATE_PAIRS: usize = MAX_OFFLINE_TRACKS * (MAX_OFFLINE_TRACKS - 1) / 2;
/// Tracker output rows an offline profile may hold between drains. Sizing (C2): the session accepts
/// a receipt gap of [`MAX_FRAME_GAP_NS`] (60 s), over which every live track emits one tick row a
/// second until the tracker drops it at 60 s, plus at most [`MAX_OFFLINE_RECEIPT_ROWS`] update rows
/// of the cutoff itself: 12,288 * 60 + 8,192 = 745,472 rows. 2^20 = 1,048,576 holds that (the
/// earlier 262,144 held a 60 s gap only up to 4,369 tracks). Measured by the scale test: see
/// `scale_run::gap_probe`.
pub const MAX_OFFLINE_DRAIN_ROWS: usize = 1 << 20;
/// Tick rows one live track emits over a receipt gap of [`MAX_FRAME_GAP_NS`]: one a second.
pub const GAP_TICK_ROWS: usize = (MAX_FRAME_GAP_NS / SECOND_NS) as usize;
/// Update rows one receipt cutoff of the largest offline profile can add to the output table.
pub const MAX_OFFLINE_RECEIPT_ROWS: usize = crate::session::RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
pub const MAX_DRAIN_ROWS: usize = 4096;

// Capacities of the big fixed tables, each derived from what a profile admits (cut 3 to 5 of the
// memory plan). The measured peaks at 10,000 aircraft over CONUS in 600 s (seed 20261201) are
// the check, not the source: 15,907 candidate pairs, 14,100 drain rows (1.36 MiB), 351 open
// alerts, 27 closed alerts a frame and no ended track.

/// Pairs the conflict alert's grid can hand to the candidate table in one cycle: every pair of
/// `max_tracks`, and no more than the cycle's work budget, because the scan spends one unit of
/// work on each track it meets in a cell before it appends that pair (`oa_ca` `grid_scan`), so a
/// cycle finds at most `work` pairs. A table of this size never fills; if it did, the nearest
/// pairs are kept and every drop is counted and degrades the net. At 12,288 tracks and the 8.4 M
/// work budget: 8,388,608 (the table was 75,491,328, all pairs, 1.2 GiB reserved), 527 times the
/// peak of 15,907.
pub const fn candidate_capacity(max_tracks: usize, work_per_frame: u64) -> usize {
    let pairs = max_tracks * max_tracks.saturating_sub(1) / 2;
    smaller(pairs as u64, work_per_frame) as usize
}

/// The most candidate pairs a profile must be able to hold, whatever its work budget allows.
/// The 10,000-aircraft loads measured 15,907 pairs a cycle over CONUS and 202,169 packed into the
/// dense variant (seed 20261201, 600 s); 1,048,576 is 5.2 times the larger, 16 MiB of table and
/// 24 MiB of sort keys. A cycle that finds more keeps the nearest pairs and counts every drop
/// (`candidates_dropped`), which degrades the net, as it did when the table held every pair.
pub const CANDIDATE_TABLE_CEILING: usize = 1 << 20;

/// The least `max_candidate_pairs` a profile may set: [`candidate_capacity`], but never above
/// [`CANDIDATE_TABLE_CEILING`]. Profiles that reserve more keep it.
pub const fn required_candidate_capacity(max_tracks: usize, work_per_frame: u64) -> usize {
    smaller(
        candidate_capacity(max_tracks, work_per_frame) as u64,
        CANDIDATE_TABLE_CEILING as u64,
    ) as usize
}

/// Open alerts the scale profile holds: 4.6 times the 7,186 the dense 10,000-aircraft load peaked
/// at (351 over CONUS), 3 MiB for the state and for the closed-alert log each. A full table drops
/// the alert that would open and counts it (`open_dropped`), as before.
pub const SCALE_OPEN_ALERTS: usize = 32_768;

/// The smaller of two sizes, written without a comparison so that equal inputs have one reading.
const fn smaller(a: u64, b: u64) -> u64 {
    a - a.saturating_sub(b)
}

/// Open conflict alerts a profile holds. No traffic fixes a bound below the alert's own ceiling
/// (stacked aircraft are in conflict in every pair), so the table is sized to this many partners
/// for each track slot, never more than every pair: 16 * 12,288 = 196,608, 560 times the peak of
/// 351 (it was 1,048,576). A full table drops the alert that would open, counts it
/// (`open_dropped`) and degrades the net; an alert already open is never dropped. Every closed
/// alert was open, so the closed-alert log of a cycle never needs more than this.
pub const OPEN_ALERTS_PER_TRACK: usize = 16;
pub const fn open_alert_capacity(max_tracks: usize) -> usize {
    let pairs = max_tracks * max_tracks.saturating_sub(1) / 2;
    smaller(pairs as u64, (max_tracks * OPEN_ALERTS_PER_TRACK) as u64) as usize
}

/// Tracker output rows one frame can drain at `max_tracks`: a tick row a second from every track
/// over the longest receipt gap, plus the update rows of the cutoff itself
/// ([`MAX_OFFLINE_RECEIPT_ROWS`]). At 12,288 tracks: 12,288 * 60 + 8,192 = 745,472 (it was
/// 1,048,576), 53 times the 1-second-frame peak of 14,100. The requirement that a 60 s gap at 10,000
/// aircraft is accepted holds with 10,000 * 60 + 8,192 = 608,192.
pub const fn gap_drain_rows(max_tracks: usize) -> usize {
    max_tracks * GAP_TICK_ROWS + MAX_OFFLINE_RECEIPT_ROWS
}

/// Tracker output rows a frame holds at `max_tracks`: the rows stamped at the frame's own time,
/// which are the one tick of every live track (`max_tracks`) and the update rows of the cutoff
/// ([`MAX_OFFLINE_RECEIPT_ROWS`]). Older rows are not stored (`TrackOutput::keep_from_ns`), so a
/// 60 s receipt gap no longer needs [`gap_drain_rows`]. At 12,288 tracks: 12,288 + 8,192 =
/// 20,480 (it was 745,472). A frame with more such rows overflows the table, counted, and is
/// refused as before.
pub const fn frame_drain_rows(max_tracks: usize) -> usize {
    max_tracks + MAX_OFFLINE_RECEIPT_ROWS
}

/// Entries the tracker's log of ended tracks needs between two readings. The session empties it
/// every frame (`account_frame_loss`), so it holds one frame's ends: every track that was live
/// at the start (`max_tracks`) plus every track the frame's events can start (one per update row,
/// [`MAX_OFFLINE_RECEIPT_ROWS`]), each ending at most once; and never more than the output table
/// (the older sizing). 20,480 at 12,288 tracks (it was 1,048,576). A full log counts the entry
/// it cannot hold (`overflow`), and the reader then treats every alerting track that is no longer
/// live as lost.
pub const fn tracker_log_capacity(max_tracks: usize, drain_rows: usize) -> usize {
    smaller(
        (max_tracks + MAX_OFFLINE_RECEIPT_ROWS) as u64,
        drain_rows as u64,
    ) as usize
}
/// Recorded-hour engineering timing values, mirrored from
/// `oa-track-tools/src/score.rs::SCORING_FIXED_10_30_120_*` (profile V1).
pub const RECORDED_HOUR_EXPECTED_INTERVAL_NS: i64 = 10 * SECOND_NS;
pub const RECORDED_HOUR_INIT_INTERVAL_NS: i64 = 30 * SECOND_NS;
pub const RECORDED_HOUR_DROP_AFTER_NS: i64 = 120 * SECOND_NS;
/// The default scope frame and the console's smallest scope: the strip's minimum width, 6 + 119 * 8 + 4 = 962, where 119 is
/// the characters of the widest banner line.
pub const FRAME_WIDTH: u32 = 962;
pub const FRAME_HEIGHT: u32 = 600;
pub const REVIEW_FRAME_WIDTH: u32 = 1_600;
pub const REVIEW_FRAME_HEIGHT: u32 = 1_200;
/// Base allowance for mode, maximum console text, and two safety summaries; the shared status
/// plan adds the data-block omission row's exact maximum bytes at admission.
pub(crate) const STATUS_AUX_TEXT_BYTES: usize = 256;
/// C7: control redraws over the entire offline session, including ordinary completed frames.
pub const MAX_PRESENTATION_UPDATES: usize = 8192;
const MAX_PAIRS: usize = MAX_TRACKS * (MAX_TRACKS - 1) / 2;
const CA_CONNECTOR_LAYER: u8 = 12;
const CA_LABEL_LAYER: u8 = 15;
/// Bytes of a CA label: `CA`. Who the pair is, and doubt about it, are in the CA list and the
/// connector (dashed for doubt), because a label with two identities cannot be kept clear of the
/// other text of a dense scope.
const CA_LABEL_BYTES: usize = 2;
/// A doubted pair's connector is drawn as this many dashes (lines, 2 px wide) from one aircraft
/// to the other; an undoubted pair's is one line.
const CA_DASHES_PER_CONNECTOR: usize = 16;
/// At most this many connectors of one frame are dashed, so the line reservation stays bounded
/// whatever the open-alert limit; a doubted pair past it is drawn solid and its list row still
/// ends in `?`.
const CA_DASHED_CONNECTORS: usize = 64;
/// Rows of the CA list below its heading. More active pairs than this are counted in the heading
/// (`CA n (+k NOT LISTED)`), problem pairs first so a pair that cannot be drawn is never the one
/// left off.
const CA_LIST_ROWS: usize = oa_display::core::alert_list::ROWS;
const CA_LIST_MARGIN_PX: i32 = oa_display::core::alert_list::MARGIN_PX;
/// Bytes of the list heading (`CA 4294967295 (+4294967295 NOT LISTED)` is 38) and of one row
/// (two eight-character identities, `/`, `?` and ` NO POSITION`).
const CA_LIST_HEADING_BYTES: usize = 40;
const CA_LIST_ROW_BYTES: usize = 33;
/// Bytes of the note `CA DOUBT NOT DASHED 4294967295` under the CA heading.
const CA_DOUBT_NOTE_BYTES: usize = 32;
/// Rows of the MSAW list below its heading `LA <n>`, with the same overflow rule as the CA list.
const MSAW_LIST_ROWS: usize = oa_display::core::alert_list::ROWS;
/// Bytes of the MSAW heading and of one row: an identity of at most eight characters, ` WARNING`
/// (or ` CAUTION`, ` LOST`), `?` and ` NO POSITION`.
const MSAW_LIST_HEADING_BYTES: usize = 40;
const MSAW_LIST_ROW_BYTES: usize = 32;
/// Bytes of the `SURVEILLANCE LOST` notice drawn over the scope.
const SURVEILLANCE_LOST_BYTES: usize = 24;
/// Text rows the data-age line, the lost-surveillance notice and the CA list add to the status
/// reservation, and their bytes.
const NOTE_TEXT_ROWS: usize = 1 + 1 + 1 + 1 + CA_LIST_ROWS + 1 + MSAW_LIST_ROWS;
const NOTE_TEXT_BYTES: usize = oa_display::core::safety::DATA_AGE_TEXT_BYTES
    + SURVEILLANCE_LOST_BYTES
    + CA_LIST_HEADING_BYTES
    + CA_DOUBT_NOTE_BYTES
    + CA_LIST_ROWS * CA_LIST_ROW_BYTES
    + MSAW_LIST_HEADING_BYTES
    + MSAW_LIST_ROWS * MSAW_LIST_ROW_BYTES;
/// Doubt flags of a conflict-alert pair, as `oa_ca::Alert::flags` publishes them: an altitude or
/// vertical rate unknown, a coasting or uncertain track, an unconfirmed identity (either aircraft,
/// at some cycle of the alert). A set bit puts a `?` on the label.
const CA_DOUBT_FLAGS: u16 = oa_ca::AF_ALT_UNKNOWN
    | oa_ca::AF_RATE_UNKNOWN
    | oa_ca::AF_COAST
    | oa_ca::AF_UNCERTAIN
    | oa_ca::AF_IDENTITY_UNCONFIRMED;
/// The same for an MSAW alert (`oa_msaw::Alert::flags`): rate unknown, coast, uncertain,
/// unconfirmed identity, and an altitude judged at an extrapolated (stale) value.
const MSAW_DOUBT_FLAGS: u16 = oa_msaw::AF_RATE_UNKNOWN
    | oa_msaw::AF_COAST
    | oa_msaw::AF_UNCERTAIN
    | oa_msaw::AF_IDENTITY_UNCONFIRMED
    | oa_msaw::AF_STALE_EXTRAPOLATED;
// C2/C7: at most max_open=MAX_PAIRS episodes can close in one cycle, and each retained
// track can lose altitude once. Both logs are captured in frame evidence and drained every
// cycle; storage therefore depends on simultaneous traffic, never the session's frame count.
const MAX_CLOSED_ALERTS_PER_CYCLE: usize = MAX_PAIRS;
// C2/C6: at most one new address per admitted event, bounded across the offline session.
// Keeping the latest accepted barometric source time also preserves tentative-track evidence.

/// Validated per-run capacities for an offline replay. Existing constructors continue to use
/// [`DEFAULT_SURVEILLANCE_PROFILE`]; the recorded profile is separately selected and bounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurveillanceProfile {
    pub max_tracks: usize,
    pub max_frames: usize,
    pub max_drain_rows: usize,
    pub max_baro_evidence: usize,
    pub max_open_alerts: usize,
    pub max_candidate_pairs: usize,
    pub max_ca_work_per_frame: u64,
    pub max_presentation_updates: usize,
    pub render_scope: bool,
    pub tracker_timing: TrackerTimingProfile,
    pub frame_width: u32,
    pub frame_height: u32,
    /// Existing map layer switches supplied to the scope scene.
    pub map_layers: oa_display::core::scene::Layers,
    /// Restrict airport points to those with a coded procedure; non-IFR airports are otherwise
    /// shown only within the view's existing non-IFR distance threshold.
    pub ifr_airports_only: bool,
    /// Let the explicitly detailed review use fixes up to its current view range.
    pub fixes_to_view_range: bool,
    /// The picture is frozen, and the data age is in the alert colour, when the newest track
    /// update is at least this old. Positive.
    pub frozen_limit_ns: i64,
    /// The position this scope is (OA-DSP-104), named as a flight view names its owner. A
    /// corroborated flight owned by this unit draws as owned (white, full block), another unit's as
    /// not owned (green, limited block); `None` draws no ownership.
    pub scope_unit: Option<[u8; 8]>,
    /// Draw the coast list and the status area (OA-DSP-108, OA-DSP-109). Absent (`false`) draws
    /// neither; only the live console profile sets it.
    pub furniture: bool,
    /// The viewing profile (OA-DSP-016 legibility): pixel pitch in micrometres and viewing distance
    /// in millimetres, both or neither, checked by `profile_new` at startup. With none, every size
    /// is today's. With one, the data blocks (and their alert tag row) take the size the profile
    /// needs; the other rows are not yet scaled by it.
    pub pitch_um: Option<u16>,
    pub distance_mm: Option<u16>,
    /// Display brightness, percent, checked by `brightness_new` at startup. `None` and 100 leave
    /// every frame byte for byte as it is.
    pub brightness_pct: Option<u8>,
}

/// Explicit timing configuration for report confirmation and track retention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerTimingProfile {
    /// Historical one-second cadence used by live-style and recorded-peak profiles.
    DefaultV1,
    /// Fixed 10/30/120-second engineering profile for sparse archived reports.
    ArchivedFixed10_30_120V1,
}

/// The frozen-picture limit of the default profiles: the newest track update at least this old.
pub const DEFAULT_FROZEN_LIMIT_NS: i64 = 5 * SECOND_NS;

pub const DEFAULT_SURVEILLANCE_PROFILE: SurveillanceProfile = SurveillanceProfile {
    max_tracks: MAX_TRACKS,
    max_frames: MAX_FRAMES,
    max_drain_rows: MAX_DRAIN_ROWS,
    max_baro_evidence: crate::session::MAX_SESSION_EVENTS,
    max_open_alerts: MAX_CLOSED_ALERTS_PER_CYCLE,
    max_candidate_pairs: MAX_PAIRS,
    max_ca_work_per_frame: 1_000_000,
    max_presentation_updates: MAX_PRESENTATION_UPDATES,
    render_scope: true,
    tracker_timing: TrackerTimingProfile::DefaultV1,
    frame_width: FRAME_WIDTH,
    frame_height: FRAME_HEIGHT,
    map_layers: oa_display::core::scene::layers_all(),
    ifr_airports_only: false,
    fixes_to_view_range: false,
    frozen_limit_ns: DEFAULT_FROZEN_LIMIT_NS,
    scope_unit: None,
    furniture: false,
    pitch_um: None,
    distance_mm: None,
    brightness_pct: None,
};
const FEED_NAMES: [[u8; 8]; 5] = [
    *b"TRACK\0\0\0",
    *b"FLIGHT\0\0",
    *b"ROUTE\0\0\0",
    *b"WEATHER\0",
    *b"ADAPT\0\0\0",
];

/// A3 exception: at most 32 offline output records; every consumer reads the whole record.
/// Status flags are in a separate column (A6); every value here is fixed point (A9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct ObservedTrack {
    pub state_ns: i64,
    pub newest_source_ns: i64,
    pub address: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub altitude_ft: i32,
    pub vertical_rate_fpm: i32,
    pub east_mmps: i32,
    pub north_mmps: i32,
    pub r95_mm: u32,
}
const _: () = assert!(core::mem::size_of::<ObservedTrack>() == 48);

/// One track's altitude conformance: the memory, the newest measurement it has folded in (the
/// decision runs once for each track update, not once a frame) and the alert it gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AltConformSlot {
    source_ns: i64,
    mem: AltConformMem,
    alert: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurveillanceConfig {
    pub centre_lat_e7: i32,
    pub centre_lon_e7: i32,
    pub range_nm: f64,
}
// A7.2: cold startup configuration.

pub struct Surveillance {
    tracker: Tracker,
    /// The radar fusion of a run that named a radar site table (OA-REG-098); none otherwise, and
    /// then every read and write of the tracker is the one it always was. With it the session's
    /// tracks are the fusion's, and `tracker` is a one-track stub.
    fusion: Option<Box<crate::radar_fusion::SessionRadar>>,
    /// The audit record of the key changes the fusion made (OA-REG-100); empty without one.
    key_renames: key_rename::KeyRenames,
    drain: TrackOutput,
    scope: Replay,
    ca: oa_ca::CaState,
    alerts: oa_ca::AlertLog,
    events: oa_ca::EventLog,
    states: StateTable,
    inhibits: Box<InhibitTable>,
    ended_controls: Box<crate::alert_control::EndedControls>,
    /// The facility's alert-control limits from the issued preset; none without one.
    alert_policy: oa_safety::inhibit::InhibitConfig,
    seen: [Option<i64>; 5],
    down: [bool; 5],
    track_down: bool,
    track_measurement_seen_ns: Option<i64>,
    /// The raw picture's table and the step-down decision (OA-DSP-146).
    raw: crate::raw_fallback::RawFallback,
    measurement_rejections: u64,
    previous_ns: Option<i64>,
    frames: usize,
    completed: bool,
    failed: bool,
    /// The frame's row buffers, kept between frames so each frame reuses them instead of
    /// allocating and freeing them; `None` until the first frame, and after a frame that failed.
    frame_scratch: Option<FrameScratch>,
    /// The frame's address index buffers, kept like `frame_scratch`.
    frame_index: Option<FrameIndex>,
    /// The callsigns the frame's conflict and terrain lists read, refilled each frame in place.
    names_scratch: CaNames,
    /// The frame's block tags, assigned altitudes and ownership, refilled each frame in place.
    scene_scratch: SceneMarks,
    overlay_base: Option<OverlayBase>,
    presentation_updates: usize,
    map_labels_yielded: usize,
    data_blocks_not_placed: usize,
    data_blocks_decluttered: usize,
    /// The selected flight's ownership line did not fit the frame at the last control redraw.
    ownership_clipped: bool,
    /// The text sizes every row of the session is drawn at: today's unless a position profile
    /// was set before the first frame ([`surveillance_set_position`]).
    sizes: TextSizes,
    /// The selected flight's ownership, set by the runtime before each control redraw; none draws
    /// no line. It is overlay input only: the observed frame and its base never carry it.
    ownership: Option<OwnershipLine>,
    /// The conflict probe's banner state, set by the runtime: kept across presentations until the
    /// next probe cycle sets it again.
    probe_banner: oa_display::core::safety::ProbeBanner,
    priority_text_start: Option<usize>,
    /// Set by the runtime around a frame finish that the controls redraw follows in the same
    /// step: the finish then leaves the raster, the brightness and the digest to that redraw,
    /// which draws the whole list again and is the frame of record.
    defer_raster_to_controls: bool,
    /// A frame-sized buffer for drawing the whole list beside each redraw that drew only what
    /// changed, so the two can be compared; empty (the default) when no one is checking.
    redraw_check: Vec<u8>,
    /// Control redraws hold their frame and leave its digest to be taken after it is shown (see
    /// [`surveillance_defer_digests`]); the digest and the evidence line are the same either way.
    defer_digests: bool,
    traffic_blocks: Vec<BlockGroup>,
    /// The index the declutter pass looks obstacles up in; sized once, cleared every pass.
    block_grid: BlockGrid,
    /// The rows the scope build reads, kept from frame to frame for the room their columns grew
    /// to; emptied and filled again every frame.
    scope_rows: RowStore,
    /// Addresses (strictly increasing) whose traffic detail is `SymbolOnly` in the current frame:
    /// the renderer draws their symbol and no data block, so block collection expects none.
    symbol_only_targets: Vec<u32>,
    /// The controller's tools (range and bearing, halos, readouts, quick looks); empty draws nothing.
    ctl: oa_display::core::ctl_tools::CtlTools,
    msaw: Option<crate::msaw_bridge::RegionalMsaw>,
    msaw_marker_budget: usize,
    baro_seen: BTreeMap<u32, BaroEvidence>,
    /// The newest rate of each address whose rate widens its bound (OA-CA-064).
    fast_rates: BTreeMap<u32, FastRate>,
    /// The expected report interval of the surveillance feed, from the gaps of all its aircraft
    /// (row w2-62), boxed: the window is 20 KiB.
    feed_interval: Box<crate::feed_interval::FeedInterval>,
    /// How reported rates and the gaps between reports run in the feed (row w2-62), measured only,
    /// boxed: the histograms are 10 KiB.
    rate_stats: Box<crate::rate_stats::RateStats>,
    altitude_out_of_range: u64,
    vertical_rate_out_of_range: u64,
    /// Addresses live when a declared outage's gap was accepted, until the resuming frame counts
    /// the ones the tracker dropped over the gap.
    outage_tracks: Option<Vec<u32>>,
    /// A frame without surveillance keeps its rows in `withheld_rows` (the Mode C intruder alert
    /// reads them whatever the mode shows). Not part of the frame, whose digests are pinned.
    keep_withheld_rows: bool,
    /// The buffers are kept between frames, and grow only to the most rows a frame has had, so a
    /// lowered mode's frame allocates nothing for them once they have grown.
    withheld_rows: (Vec<ObservedTrack>, Vec<u16>),
    /// The last frame's rows are in `withheld_rows`.
    withheld_held: bool,
    /// The frame being finished has no rows because the tracker's output could not be built
    /// (OA-DSP-146): its nets hold their alerts, its callsigns are kept, and it holds no rows.
    unbuilt: bool,
    tracks_dropped_in_outage: u64,
    baro_table_full: u64,
    fast_rates_table_full: u64,
    rate_disagrees: u64,
    track_callsigns: BTreeMap<u32, TrackCallsignEvidence>,
    /// The callsign each track last reported, as the scope's targets read it: `track_callsigns`
    /// as a table, kept with it by [`track_callsign_set`] and [`track_callsign_drop`].
    scope_callsigns: Callsigns,
    /// The altitude conformance memory of each track with an assigned or interim altitude, by
    /// address and never more than the profile's track capacity; an entry goes with its track, so
    /// a slot the tracker reuses starts from nothing.
    alt_conform: BTreeMap<u32, AltConformSlot>,
    /// The frame on which each raised level bust alert was first raised, by address: the order of
    /// the strip's `ALT` line (longest raised first). Only raised alerts have an entry.
    alt_raised: BTreeMap<u32, u64>,
    /// The aircraft named on the strip's `ALT` line this frame, in its order (OA-DSP-118).
    notice_alt: Vec<String>,
    /// The route conformance (OA-FLT-062), present only when the run gave every setting.
    route_conform: Option<Box<crate::route_conform::RouteConform>>,
    /// The route conformance lines of the status strip for this frame; empty when not configured.
    notice_route: Option<crate::route_conform::RouteStatus>,
    /// The holds notice of this cutoff (OA-DSP-125); `None` unless the run has hold limits and a
    /// hold has a passed EFC or a gone flight, or its list was refused.
    notice_hold: Option<String>,
    /// Live flights holding no beacon code, `None` without a bank or when there are none
    /// (OA-FLT-065); the last part of the track-loss row, and the first to give way.
    notice_codes: Option<String>,
    /// The converging-runway ghosts to draw and their status text (OA-DSP-130); `None` unless the
    /// run gave a CRDA config. Display only: nothing here is read by any safety net.
    crda: Option<Box<CrdaDraw>>,
    /// The wake spacing cues to draw and their status text (OA-DSP-157); `None` unless the run
    /// gave a wake config. Display only: nothing here is read by any safety net.
    wake: Option<Box<WakeDraw>>,
    /// The special use areas the run carries and their status (OA-DSP-136); `None` without a file.
    sua: Option<Box<crate::sua::SuaSet>>,
    /// The owner sectors the position of this scope holds (OA-FLT-063); `None` unless the run has
    /// a sector config and the console has said which position it is. When set, a flight is owned
    /// if its owner is one of these, instead of the profile's `scope_unit`.
    scope_sectors: Option<Vec<[u8; 8]>>,
    /// The open point-outs between positions, set at each cutoff; the scope marks the ones that
    /// join its position. Display only: nothing here is read by a safety net.
    pointout_pending: Vec<crate::commands::PendingPointOut>,
    /// The positions of the point-outs that are open only because their end could not be recorded
    /// (OA-FLT-071); the strip tells the positions that are party to one how many there are.
    pointout_unrecorded: crate::commands::Unrecorded,
    /// Aircraft whose first report the tracker holds unconfirmed, drawn as a plain display-only
    /// symbol until the tracker confirms the track or the report ages out. Display only: nothing
    /// here is read by the tracker, conflict alert or terrain warning.
    first_reports: BTreeMap<u32, FirstReport>,
    first_reports_enabled: bool,
    first_reports_expired: u64,
    first_reports_overflow: u64,
    /// First-report symbols drawn in the current frame.
    first_reports_shown: u32,
    ground_transitions: BTreeMap<u32, GroundCausality>,
    ground_transitions_applied: u64,
    ground_transitions_unmatched: u64,
    ground_transitions_stale: u64,
    profile: SurveillanceProfile,
    tracker_drop_after_ns: i64,
    ca_run: CaRunSettings,
    /// The onset measurement of a recorded hour; none otherwise. It only reads the alert tables.
    ca_onsets: Option<crate::ca_onset::CaOnsetLedger>,
    /// What the tracker counted that left aircraft out of the frame, and the lost alerting tracks.
    loss: TrackLossState,
    /// The not-shown count and the lost alerting tracks the current frame's strip carries.
    notice_tracks_not_shown: u32,
    /// Tracks marked ISR in the last finished frame (OA-DSP-140), drawn on the track-loss row.
    notice_isr: u32,
    /// The session's record of radar plots and the 3 NM eligibility verdicts (OA-CA-070).
    separation: crate::separation_mode::SeparationMode,
    notice_lost_tracks: Vec<LostAlertTrack>,
    /// The refused-input line the current frame's strip carries; none when nothing was refused.
    notice_refused_inputs: Option<String>,
    /// Inputs not logged since the input log stopped; drawn on the track-loss row.
    notice_log_stopped: Option<u64>,
    /// Test fault injection: addresses whose frame-time rows are discarded, as a tracker that
    /// lost a row would leave them.
    #[cfg(test)]
    test_hidden_rows: Vec<u32>,
    /// Test oracle: keep every tracker output row of a frame, as the table did before it dropped
    /// the rows older than the frame (see `surveillance_begin`).
    #[cfg(test)]
    test_keep_all_rows: bool,
    /// Test fault injection: the least number of data blocks the frame reports not placed.
    #[cfg(test)]
    test_force_data_blocks: usize,
    /// Test fault injection: the error the frame's rows fail with, before they are built.
    #[cfg(test)]
    test_prepare_error: Option<&'static str>,
    /// Test fault injection: the frame's products fail after its rows are built.
    #[cfg(test)]
    test_products_error: bool,
}

/// Where a session's conflict-alert settings came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaSource {
    /// The development settings of this tool: not facility minima.
    Development,
    /// The facility preset bound into a verified issued adaptation package.
    Preset,
}

/// The conflict-alert settings a session runs on, kept as plain data for the run record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaRunSettings {
    pub source: CaSource,
    /// Horizontal minimum of the default volume, metres.
    pub default_h_m: f64,
    /// Vertical minimum of the default volume, feet.
    pub default_v_ft: f64,
    pub look_ahead_ns: i64,
    /// SHA-256 of the exact preset bytes when `source` is `Preset`.
    pub preset_sha256: Option<[u8; 32]>,
}

/// The airspace model the surveillance's scope replay holds (a second copy of the runtime's).
pub(crate) fn scope_model(s: &Surveillance) -> &Model {
    oa_scope_replay::frame::replay_model(&s.scope)
}

/// The bytes of one entry of a map by aircraft address: the key and the value, stored apart.
const fn address_entry_bytes<V>() -> usize {
    core::mem::size_of::<u32>() + core::mem::size_of::<V>()
}

/// The rows of the callsign table and the per-frame scratch of the scope build.
fn frame_scratch_rows(s: &Surveillance, rows: &mut crate::scale_memory::Rows) {
    use crate::scale_memory::RUNTIME;
    rows.lower_bound(
        RUNTIME,
        "scope callsigns (scope_callsigns)",
        1,
        oa_scope_replay::store::callsigns_reserved_bytes(&s.scope_callsigns),
        "the held list and the columns' room, in bytes; no overhead of its own",
    );
    rows.vec(
        RUNTIME,
        "frame callsign rows (names_scratch)",
        &s.names_scratch.rows,
    );
    rows.vec(
        RUNTIME,
        "frame block tags (scene_scratch.alerts)",
        &s.scene_scratch.alerts,
    );
    rows.vec(
        RUNTIME,
        "frame assigned altitudes (scene_scratch.assigned)",
        &s.scene_scratch.assigned,
    );
    rows.vec(
        RUNTIME,
        "frame ownership marks (scene_scratch.ownership)",
        &s.scene_scratch.ownership,
    );
}

/// Reads the size of every buffer of the surveillance, for the scale tool's memory report. Read
/// only; nothing in the session uses it. The scope's target set, scene index and scratch are
/// private to their crates and come as address and length only.
pub(crate) fn memory_rows(s: &Surveillance, rows: &mut crate::scale_memory::Rows) {
    use crate::scale_memory::RUNTIME;
    tracker_memory_rows(s, rows);
    if let Some(radar) = &s.fusion {
        // The fusion's own tables, reserved at start (OA-REG-098); it counts them, so the row
        // holds its bytes and not their residence.
        let owned = radar.owned_bytes();
        rows.counted(
            RUNTIME,
            "radar fusion tables",
            crate::scale_memory::Bytes {
                reserved: owned,
                used: owned,
            },
        );
    }
    let c = oa_ca::ca_buffers(&s.ca);
    rows.vec(RUNTIME, "CA grid cell tables", c.lon_cells);
    rows.vec(RUNTIME, "CA grid cell tables", c.first_cell);
    rows.vec(RUNTIME, "CA grid cell tables", c.cos_edge);
    rows.vec(RUNTIME, "CA per-track tables", c.scratch);
    rows.vec(RUNTIME, "CA per-track tables", c.obs);
    rows.vec(RUNTIME, "CA per-track tables", c.cos_lat);
    rows.vec(RUNTIME, "CA per-track tables", c.tan_lat);
    rows.vec(RUNTIME, "CA per-track tables", c.unit);
    rows.vec(RUNTIME, "CA per-track tables", c.speed);
    rows.vec(RUNTIME, "CA per-track tables", c.frames);
    rows.vec(RUNTIME, "CA per-track tables", c.keys);
    rows.vec(RUNTIME, "CA candidate pairs", c.cands);
    rows.vec(RUNTIME, "CA open alerts", c.open);
    rows.vec(RUNTIME, "CA altitude records", c.alt_prev);
    rows.vec(RUNTIME, "CA altitude records", c.alt_next);
    rows.vec(
        RUNTIME,
        "closed-alert log (AlertLog.items)",
        &s.alerts.items,
    );
    rows.vec(RUNTIME, "altitude-loss event log", &s.events.items);
    rows.lower_bound(
        RUNTIME,
        "scope row store (columns kept between frames)",
        1,
        oa_scope_replay::store::store_reserved_bytes(&s.scope_rows),
        "BTreeMap of per-address columns: the columns' room, in bytes; node overhead not visible",
    );
    rows.vec(
        RUNTIME,
        "declutter place masks (BlockGrid.prev_masks, spare_masks)",
        &s.block_grid.prev_masks,
    );
    rows.vec(
        RUNTIME,
        "declutter place masks (BlockGrid.prev_masks, spare_masks)",
        &s.block_grid.spare_masks,
    );
    frame_scratch_rows(s, rows);
    rows.vec(
        RUNTIME,
        "declutter unplaced marks (BlockGrid.spare_marks)",
        &s.block_grid.spare_marks,
    );
    rows.fixed(RUNTIME, "CA state table (StateTable, inline)", &s.states);
    rows.fixed(RUNTIME, "inhibit table (boxed)", &*s.inhibits);
    rows.fixed(RUNTIME, "ended alert controls (boxed)", &*s.ended_controls);
    let replay = &s.scope;
    rows.vec(RUNTIME, "scope raster pixels (Replay.buf)", &replay.buf);
    list_rows(&replay.list, rows);
    scope_private_rows(replay, rows);
    rows.lower_bound(
        RUNTIME,
        "baro_seen map",
        address_entry_bytes::<BaroEvidence>(),
        s.baro_seen.len(),
        "BTreeMap: entries only, node overhead and spare capacity not visible",
    );
    rows.fixed(
        RUNTIME,
        "feed expected-interval window (boxed)",
        &*s.feed_interval,
    );
    rows.fixed(
        RUNTIME,
        "reported-rate and report-gap histograms (boxed)",
        &*s.rate_stats,
    );
    rows.lower_bound(
        RUNTIME,
        "fast_rates map",
        address_entry_bytes::<FastRate>(),
        s.fast_rates.len(),
        "BTreeMap: entries only, node overhead and spare capacity not visible",
    );
    rows.lower_bound(
        RUNTIME,
        "track_callsigns map",
        address_entry_bytes::<TrackCallsignEvidence>(),
        s.track_callsigns.len(),
        "BTreeMap: entries only, node overhead and spare capacity not visible",
    );
    rows.lower_bound(
        RUNTIME,
        "alt_conform map",
        address_entry_bytes::<AltConformSlot>(),
        s.alt_conform.len(),
        "BTreeMap: entries only, node overhead and spare capacity not visible",
    );
    rows.lower_bound(
        RUNTIME,
        "first_reports map",
        address_entry_bytes::<FirstReport>(),
        s.first_reports.len(),
        "BTreeMap: entries only, node overhead and spare capacity not visible",
    );
    rows.lower_bound(
        RUNTIME,
        "ground_transitions map",
        address_entry_bytes::<GroundCausality>(),
        s.ground_transitions.len(),
        "BTreeMap: entries only, node overhead and spare capacity not visible",
    );
    let (raw_obs, raw_log) = s.raw.rows_for_accounting();
    rows.vec(RUNTIME, "raw_fallback observations", raw_obs);
    rows.vec(RUNTIME, "raw_fallback log", raw_log);
    rows.vec(RUNTIME, "raw_fallback policies", &s.raw.policies);
    let columns = s.raw.column_vecs();
    rows.vec(RUNTIME, "raw_fallback column t_ns", &columns.t_ns);
    rows.vec(RUNTIME, "raw_fallback column addr", &columns.addr);
    rows.vec(RUNTIME, "raw_fallback column lat_e7", &columns.lat_e7);
    rows.vec(RUNTIME, "raw_fallback column lon_e7", &columns.lon_e7);
    rows.vec(RUNTIME, "raw_fallback column alt_ft", &columns.alt_ft);
    rows.vec(RUNTIME, "raw_fallback column unknown", &columns.unknown_u16);
    rows.vec(RUNTIME, "traffic_blocks", &s.traffic_blocks);
    rows.vec(RUNTIME, "symbol_only_targets", &s.symbol_only_targets);
    rows.vec(RUNTIME, "notice_lost_tracks", &s.notice_lost_tracks);
    if let Some(live) = &s.outage_tracks {
        rows.vec(RUNTIME, "outage_tracks", live);
    }
    if s.fusion.is_some() {
        rows.vec(RUNTIME, "key change record", s.key_renames.table());
    }
    if let Some(msaw) = &s.msaw {
        crate::msaw_bridge::memory_rows(msaw, rows);
    }
}

/// The scope replay's target set, scene index, label scratch, row order and cached background.
fn scope_private_rows(
    replay: &oa_scope_replay::frame::Replay,
    rows: &mut crate::scale_memory::Rows,
) {
    use crate::scale_memory::RUNTIME;
    use oa_display::core::traffic::{targets_capacity, targets_columns, MAX_TRAIL};
    let c = targets_columns(&replay.set);
    let cap = targets_capacity(&replay.set);
    let name = "scope target set";
    rows.reserved_slice(RUNTIME, name, c.lat_e7, cap);
    rows.reserved_slice(RUNTIME, name, c.lon_e7, cap);
    rows.reserved_slice(RUNTIME, name, c.track_ddeg, cap);
    rows.reserved_slice(RUNTIME, name, c.gs_dkt, cap);
    rows.reserved_slice(RUNTIME, name, c.alt_ft, cap);
    rows.reserved_slice(RUNTIME, name, c.addr, cap);
    rows.reserved_slice(RUNTIME, name, c.ident, cap);
    rows.reserved_slice(RUNTIME, name, c.ident_age_s, cap);
    rows.reserved_slice(RUNTIME, name, c.ident_state, cap);
    rows.reserved_slice(RUNTIME, name, c.callsign, cap);
    rows.reserved_slice(RUNTIME, name, c.flags, cap);
    rows.reserved_slice(RUNTIME, name, c.vrate_fpm, cap);
    rows.reserved_slice(RUNTIME, name, c.reacq_age_s, cap);
    rows.reserved_slice(RUNTIME, name, c.meas_age_s, cap);
    rows.reserved_slice(RUNTIME, name, c.r95_m, cap);
    rows.reserved_slice(RUNTIME, name, c.trail_len, cap);
    let trail = cap.saturating_mul(MAX_TRAIL);
    rows.reserved_slice(RUNTIME, name, c.trail_lat_e7, trail);
    rows.reserved_slice(RUNTIME, name, c.trail_lon_e7, trail);
    rows.reserved_slice(RUNTIME, name, c.screen_x16, cap);
    rows.reserved_slice(RUNTIME, name, c.screen_y16, cap);
    let b = oa_scope_replay::frame::replay_buffers(replay);
    let name = "scene index";
    rows.vec(RUNTIME, name, &b.index.leg_high);
    rows.vec(RUNTIME, name, &b.index.leg_border);
    rows.vec(RUNTIME, name, &b.index.point_ifr);
    rows.vec(RUNTIME, name, &b.index.boundary_own);
    let name = "scope label scratch";
    let x = b.scratch;
    rows.vec(RUNTIME, name, &x.prio);
    rows.vec(RUNTIME, name, &x.x);
    rows.vec(RUNTIME, name, &x.y);
    rows.vec(RUNTIME, name, &x.gap);
    rows.vec(RUNTIME, name, &x.w);
    rows.vec(RUNTIME, name, &x.point);
    rows.vec(RUNTIME, name, &x.order);
    rows.vec(RUNTIME, name, &x.order_tmp);
    rows.vec(RUNTIME, name, &x.outcome);
    rows.vec(RUNTIME, name, &x.cell_n);
    rows.vec(RUNTIME, name, &x.cell_box);
    rows.vec(RUNTIME, "scope raster row order", b.raster_order);
    rows.vec(
        RUNTIME,
        "scope static background cache",
        b.static_background,
    );
}

/// The tracker's buffers, its log of ended tracks and the drain table.
fn tracker_memory_rows(s: &Surveillance, rows: &mut crate::scale_memory::Rows) {
    use crate::scale_memory::RUNTIME;
    let b = oa_track::tracker_buffers(s.trk());
    // The pool's use is sampled at a frame's end; the tracker counts its own peak, exactly.
    let peak_moves =
        usize::try_from(oa_track::tracker_stats(s.trk()).moves_peak_active).unwrap_or(usize::MAX);
    let pool_taken = b
        .snaps
        .len()
        .saturating_sub(b.snap_free.len())
        .max(peak_moves);
    // The per-track columns count the slots ever used, which never fall.
    let slots = b.high;
    rows.col(RUNTIME, "tracker held run buffer", b.held, b.held_n);
    rows.col(RUNTIME, "tracker per-track columns", b.key, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.ident, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.ident_ns, slots);
    rows.col(
        RUNTIME,
        "tracker per-track columns",
        b.ident_conflict,
        slots,
    );
    rows.col(RUNTIME, "tracker per-track columns", b.state, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.first_ns, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.confirmed_ns, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.last_ns, slots);
    rows.col(
        RUNTIME,
        "tracker per-track columns",
        b.disagree_until_ns,
        slots,
    );
    rows.col(RUNTIME, "tracker per-track columns", b.expected_ns, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.updates, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.hits, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.ring_len, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.ring_head, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.mv_on, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.mv_start_ns, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.mv_first_ns, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.mv_first_sens, slots);
    rows.col(
        RUNTIME,
        "tracker per-track columns",
        b.mv_old_vote_ns,
        slots,
    );
    rows.col(
        RUNTIME,
        "tracker per-track columns",
        b.mv_resync_until_ns,
        slots,
    );
    rows.col(RUNTIME, "tracker per-track columns", b.mv_snap, slots);
    rows.col(RUNTIME, "tracker per-track columns", b.cat, slots);
    rows.col(RUNTIME, "tracker filter state (cur)", b.cur, slots);
    rows.col(RUNTIME, "tracker filter state (anchor)", b.anchor, slots);
    rows.col(
        RUNTIME,
        "tracker measurement ring",
        b.ring_m,
        slots.saturating_mul(oa_track::params::RING_DEPTH),
    );
    rows.col(
        RUNTIME,
        "tracker snapshot pool (snaps)",
        b.snaps,
        pool_taken,
    );
    rows.col(
        RUNTIME,
        "tracker snapshot pool (free stack)",
        b.snap_free,
        pool_taken,
    );
    rows.col(
        RUNTIME,
        "tracker free-slot stack",
        b.free,
        b.key.len().saturating_sub(b.free.len()),
    );
    rows.col(RUNTIME, "tracker key index", b.index, b.active);
    rows.reserved_slice(
        RUNTIME,
        "tracker confirmed-slot list",
        b.confirmed.get(..b.confirmed_n).unwrap_or(&[]),
        b.confirmed.len(),
    );
    let log = oa_track::tracker_log(s.trk());
    let name = "tracker log of ended tracks";
    rows.vec(RUNTIME, name, &log.addr);
    rows.vec(RUNTIME, name, &log.first_ns);
    rows.vec(RUNTIME, name, &log.confirmed_ns);
    rows.vec(RUNTIME, name, &log.last_ns);
    rows.vec(RUNTIME, name, &log.updates);
    rows.vec(RUNTIME, name, &log.reason);
    let d = &s.drain;
    let name = "tracker drain rows (TrackOutput)";
    rows.vec(RUNTIME, name, &d.t_ns);
    rows.vec(RUNTIME, name, &d.addr);
    rows.vec(RUNTIME, name, &d.ident);
    rows.vec(RUNTIME, name, &d.ident_ns);
    rows.vec(RUNTIME, name, &d.ident_conflict);
    rows.vec(RUNTIME, name, &d.lat_e7);
    rows.vec(RUNTIME, name, &d.lon_e7);
    rows.vec(RUNTIME, name, &d.vel_east_mps);
    rows.vec(RUNTIME, name, &d.vel_north_mps);
    rows.vec(RUNTIME, name, &d.pos_cov_m2);
    rows.vec(RUNTIME, name, &d.vel_cov_m2s2);
    rows.vec(RUNTIME, name, &d.turn_rate_rps);
    rows.vec(RUNTIME, name, &d.alt_ft);
    rows.vec(RUNTIME, name, &d.alt_var_ft2);
    rows.vec(RUNTIME, name, &d.vrate_fpm);
    rows.vec(RUNTIME, name, &d.vrate_var_fps2);
    rows.vec(RUNTIME, name, &d.mu_h);
    rows.vec(RUNTIME, name, &d.mu_v);
    rows.vec(RUNTIME, name, &d.flags);
}

/// The columns of a display list.
fn list_rows(l: &oa_display::core::list::DisplayList, rows: &mut crate::scale_memory::Rows) {
    use crate::scale_memory::RUNTIME;
    let name = "scope display list: lines";
    rows.vec(RUNTIME, name, &l.lines.x0);
    rows.vec(RUNTIME, name, &l.lines.y0);
    rows.vec(RUNTIME, name, &l.lines.x1);
    rows.vec(RUNTIME, name, &l.lines.y1);
    rows.vec(RUNTIME, name, &l.lines.colour);
    rows.vec(RUNTIME, name, &l.lines.layer);
    rows.vec(RUNTIME, name, &l.lines.width);
    let name = "scope display list: rects";
    rows.vec(RUNTIME, name, &l.rects.x0);
    rows.vec(RUNTIME, name, &l.rects.y0);
    rows.vec(RUNTIME, name, &l.rects.x1);
    rows.vec(RUNTIME, name, &l.rects.y1);
    rows.vec(RUNTIME, name, &l.rects.colour);
    rows.vec(RUNTIME, name, &l.rects.layer);
    let name = "scope display list: circles";
    rows.vec(RUNTIME, name, &l.circles.x);
    rows.vec(RUNTIME, name, &l.circles.y);
    rows.vec(RUNTIME, name, &l.circles.r);
    rows.vec(RUNTIME, name, &l.circles.colour);
    rows.vec(RUNTIME, name, &l.circles.layer);
    let name = "scope display list: polylines";
    rows.vec(RUNTIME, name, &l.polylines.start);
    rows.vec(RUNTIME, name, &l.polylines.len);
    rows.vec(RUNTIME, name, &l.polylines.colour);
    rows.vec(RUNTIME, name, &l.polylines.layer);
    rows.vec(RUNTIME, name, &l.polylines.width);
    rows.vec(RUNTIME, name, &l.poly_x);
    rows.vec(RUNTIME, name, &l.poly_y);
    let name = "scope display list: texts";
    rows.vec(RUNTIME, name, &l.texts.x);
    rows.vec(RUNTIME, name, &l.texts.y);
    rows.vec(RUNTIME, name, &l.texts.size);
    rows.vec(RUNTIME, name, &l.texts.align);
    rows.vec(RUNTIME, name, &l.texts.start);
    rows.vec(RUNTIME, name, &l.texts.len);
    rows.vec(RUNTIME, name, &l.texts.colour);
    rows.vec(RUNTIME, name, &l.texts.layer);
    rows.string(RUNTIME, name, &l.text);
}

pub(crate) fn checkpoint_clone(source: &Surveillance) -> Result<Surveillance, String> {
    let mut alerts = source.alerts.clone();
    alerts.items =
        crate::checkpoint::clone_vec(&source.alerts.items, source.alerts.items.capacity())?;
    let mut events = source.events.clone();
    events.items =
        crate::checkpoint::clone_vec(&source.events.items, source.events.items.capacity())?;
    if source.fusion.is_some() {
        return Err("a session with radar fusion has no transaction checkpoint".into());
    }
    Ok(Surveillance {
        fusion: None,
        key_renames: key_rename::KeyRenames::default(),
        tracker: oa_track::tracker_checkpoint(&source.tracker)
            .ok_or("tracker transaction checkpoint allocation refused")?,
        drain: oa_track::output_checkpoint(&source.drain)
            .ok_or("tracker drain checkpoint allocation refused")?,
        scope: oa_scope_replay::frame::replay_checkpoint(&source.scope)
            .ok_or("scope replay checkpoint allocation refused")?,
        ca: oa_ca::ca_checkpoint(&source.ca).ok_or("CA checkpoint allocation refused")?,
        alerts,
        events,
        states: source.states.clone(),
        inhibits: Box::new(source.inhibits.as_ref().clone()),
        ended_controls: Box::new(source.ended_controls.as_ref().clone()),
        alert_policy: source.alert_policy,
        seen: source.seen,
        down: source.down,
        track_down: source.track_down,
        track_measurement_seen_ns: source.track_measurement_seen_ns,
        raw: source.raw.clone(),
        measurement_rejections: source.measurement_rejections,
        previous_ns: source.previous_ns,
        frames: source.frames,
        completed: source.completed,
        failed: source.failed,
        frame_scratch: None,
        frame_index: None,
        names_scratch: CaNames::new(),
        scene_scratch: SceneMarks::default(),
        overlay_base: source.overlay_base,
        presentation_updates: source.presentation_updates,
        map_labels_yielded: source.map_labels_yielded,
        data_blocks_not_placed: source.data_blocks_not_placed,
        data_blocks_decluttered: source.data_blocks_decluttered,
        ownership_clipped: source.ownership_clipped,
        sizes: source.sizes,
        ownership: source.ownership,
        probe_banner: source.probe_banner,
        priority_text_start: source.priority_text_start,
        defer_raster_to_controls: false,
        redraw_check: Vec::new(),
        defer_digests: false,
        traffic_blocks: crate::checkpoint::clone_vec(
            &source.traffic_blocks,
            source.traffic_blocks.capacity(),
        )?,
        block_grid: source.block_grid.empty_like()?,
        scope_rows: RowStore::default(),
        ctl: source.ctl.clone(),
        symbol_only_targets: crate::checkpoint::clone_vec(
            &source.symbol_only_targets,
            source.symbol_only_targets.capacity(),
        )?,
        msaw: source
            .msaw
            .as_ref()
            .map(crate::msaw_bridge::checkpoint_clone)
            .transpose()?,
        msaw_marker_budget: source.msaw_marker_budget,
        baro_seen: source.baro_seen.clone(),
        fast_rates: source.fast_rates.clone(),
        feed_interval: source.feed_interval.clone(),
        rate_stats: source.rate_stats.clone(),
        altitude_out_of_range: source.altitude_out_of_range,
        vertical_rate_out_of_range: source.vertical_rate_out_of_range,
        outage_tracks: source.outage_tracks.clone(),
        keep_withheld_rows: source.keep_withheld_rows,
        withheld_rows: (Vec::new(), Vec::new()),
        withheld_held: false,
        unbuilt: false,
        tracks_dropped_in_outage: source.tracks_dropped_in_outage,
        baro_table_full: source.baro_table_full,
        fast_rates_table_full: source.fast_rates_table_full,
        rate_disagrees: source.rate_disagrees,
        track_callsigns: source.track_callsigns.clone(),
        scope_callsigns: source.scope_callsigns.clone(),
        alt_conform: source.alt_conform.clone(),
        alt_raised: source.alt_raised.clone(),
        notice_alt: source.notice_alt.clone(),
        route_conform: source.route_conform.clone(),
        notice_route: source.notice_route.clone(),
        notice_hold: source.notice_hold.clone(),
        notice_codes: source.notice_codes.clone(),
        crda: source.crda.clone(),
        wake: source.wake.clone(),
        sua: source.sua.clone(),
        scope_sectors: source.scope_sectors.clone(),
        pointout_pending: source.pointout_pending.clone(),
        pointout_unrecorded: source.pointout_unrecorded.clone(),
        first_reports: source.first_reports.clone(),
        first_reports_enabled: source.first_reports_enabled,
        first_reports_expired: source.first_reports_expired,
        first_reports_overflow: source.first_reports_overflow,
        first_reports_shown: source.first_reports_shown,
        ground_transitions: source.ground_transitions.clone(),
        ground_transitions_applied: source.ground_transitions_applied,
        ground_transitions_unmatched: source.ground_transitions_unmatched,
        ground_transitions_stale: source.ground_transitions_stale,
        profile: source.profile,
        tracker_drop_after_ns: source.tracker_drop_after_ns,
        ca_run: source.ca_run,
        ca_onsets: source
            .ca_onsets
            .as_ref()
            .map(crate::ca_onset::CaOnsetLedger::checkpoint_clone)
            .transpose()?,
        loss: source.loss.clone(),
        notice_tracks_not_shown: source.notice_tracks_not_shown,
        notice_isr: source.notice_isr,
        separation: source.separation.checkpoint_clone()?,
        notice_lost_tracks: source.notice_lost_tracks.clone(),
        notice_refused_inputs: source.notice_refused_inputs.clone(),
        notice_log_stopped: source.notice_log_stopped,
        #[cfg(test)]
        test_hidden_rows: source.test_hidden_rows.clone(),
        #[cfg(test)]
        test_keep_all_rows: source.test_keep_all_rows,
        #[cfg(test)]
        test_force_data_blocks: source.test_force_data_blocks,
        #[cfg(test)]
        test_prepare_error: source.test_prepare_error,
        #[cfg(test)]
        test_products_error: source.test_products_error,
    })
}

/// Callsign carried by an accepted position observation. It may survive coast frames only while
/// the live tracker emits the same address/source epoch within its configured drop interval.
/// This is observation-level corroboration data, never an authentication claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrackCallsignEvidence {
    pub callsign: [u8; 8],
    pub source_ns: i64,
}

/// The first report of an aircraft the tracker has not yet confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FirstReport {
    lat_e7: i32,
    lon_e7: i32,
    source_ns: i64,
}

/// What the first-report symbols did: drawn in this frame, and (session totals) aged out
/// unconfirmed, and refused by a full table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FirstReportStats {
    pub shown: u32,
    pub expired: u64,
    pub overflow: u64,
}

fn first_report_stats(s: &Surveillance) -> FirstReportStats {
    FirstReportStats {
        shown: s.first_reports_shown,
        expired: s.first_reports_expired,
        overflow: s.first_reports_overflow,
    }
}

/// GUESS: how long a first-report symbol stays without confirmation, 60 s. It is above the 54 s
/// p99 time to the second report measured on the 13 Nov hour; not a derived value.
pub const FIRST_REPORT_LIFETIME_NS: i64 = 60 * SECOND_NS;
/// Half-size of the plus of a first-report symbol, pixels.
const FIRST_REPORT_HALF_PX: i32 = 4;
/// Lines of one first-report symbol: the two strokes of the plus.
const FIRST_REPORT_LINES: usize = 2;
const FIRST_REPORT_LAYER: u8 = oa_display::core::traffic::LAYER_SYMBOL;

/// Turns the first-report symbols on or off. They are on by default; off, a session is exactly
/// the one without the feature (the identity test runs both).
pub fn surveillance_set_first_reports(s: &mut Surveillance, enabled: bool) {
    s.first_reports_enabled = enabled;
    if !enabled {
        s.first_reports.clear();
    }
}

/// Notes the report just offered to the tracker: when it started or restarted a tentative track
/// the report is the aircraft's first, held for the scope. A full table counts the report, never
/// evicts another aircraft.
fn note_first_report(
    s: &mut Surveillance,
    event: &NormalizedEvent,
    (lat_e7, lon_e7): (i32, i32),
    before: &TrackerStats,
    after: &TrackerStats,
) {
    if !s.first_reports_enabled {
        return;
    }
    let address = event.identity.aircraft_address;
    let report = FirstReport {
        lat_e7,
        lon_e7,
        source_ns: event.source_ns,
    };
    if after.confirmed > before.confirmed {
        s.first_reports.remove(&address);
    }
    let began = after.started > before.started
        || after.init_implausible > before.init_implausible
        || after.init_window_expired > before.init_window_expired;
    if !began {
        return;
    }
    if s.first_reports.len() < s.profile.max_tracks || s.first_reports.contains_key(&address) {
        s.first_reports.insert(address, report);
    } else {
        s.first_reports_overflow = s.first_reports_overflow.saturating_add(1);
    }
}

/// Before a frame: drops the first reports whose aircraft the tracker now holds confirmed, and
/// expires those older than [`FIRST_REPORT_LIFETIME_NS`] (counted).
fn settle_first_reports(s: &mut Surveillance, time_ns: i64, live: &[u32]) {
    s.first_reports_shown = 0;
    let mut expired = 0u64;
    s.first_reports.retain(|address, report| {
        if live.binary_search(address).is_ok() {
            return false;
        }
        let aged = time_ns
            .checked_sub(report.source_ns)
            .is_some_and(|age| age > FIRST_REPORT_LIFETIME_NS);
        expired += u64::from(aged);
        !aged
    });
    s.first_reports_expired = s.first_reports_expired.saturating_add(expired);
}

/// Draws each held first report as a plain plus in the dim colour, with no data block: a form
/// no confirmed track uses (those are squares and diamonds), so colour is not the only code.
/// It adds only display primitives; the display set, tracker and alert nets are untouched.
fn append_first_reports(
    list: &mut DisplayList,
    projection: &Projection,
    reports: &BTreeMap<u32, FirstReport>,
) -> Result<u32, String> {
    let rect = scope_rect(projection).ok_or("invalid scope bounds for first reports")?;
    let half = FIRST_REPORT_HALF_PX * 16;
    let mut shown = 0u32;
    for report in reports.values() {
        let Some((x, y)) = project(projection, report.lat_e7, report.lon_e7) else {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct CausalOrder {
    // NormalizedEvent.sequence is shared by all POS/GROUND events in Surveillance source order.
    source_ns: i64,
    sequence: u64,
}
const _: () = assert!(core::mem::size_of::<CausalOrder>() == 16);

/// What the latest ground evidence for an address says. Three inputs are kept apart: an airborne
/// position (`Airborne`), a ground report (`OnGround`), and a tie or a contradicted ground report
/// (`Unknown`). The default is `Airborne`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
enum GroundEvidence {
    #[default]
    Airborne,
    OnGround,
    Unknown,
}

/// One entry per live address: the latest causal order and what that evidence says. It replaces
/// the prior eight-byte ground timestamp with a 24-byte value, adding at most 16 bytes per
/// configured live-track slot. It is only ever cloned for a checkpoint, never written as bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GroundCausality {
    latest: CausalOrder,
    state: GroundEvidence,
}
const _: () = assert!(core::mem::size_of::<GroundCausality>() == 24);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PhaseCandidateStatus {
    Applicable,
    Unmatched,
    Stale,
}

/// Classifies phase evidence against the live tracker and its current causal key. This is the
/// single consumer-side applicability decision used by cutoff admission.
pub(crate) fn phase_candidate_status(
    s: &Surveillance,
    event: &NormalizedEvent,
) -> Result<PhaseCandidateStatus, String> {
    let address = event.identity.aircraft_address;
    let live = tracker_live_iter(s.trk()).any(|(live_address, _)| live_address == address);
    if !live {
        return Ok(PhaseCandidateStatus::Unmatched);
    }
    let Some(evidence) = s.ground_transitions.get(&address) else {
        return match event.kind {
            EventKind::Ground => Err("matched track has no bounded ground-causality entry".into()),
            EventKind::GroundUnknown => Ok(PhaseCandidateStatus::Unmatched),
            _ => Err("phase classification received a non-phase event".into()),
        };
    };
    let order = CausalOrder {
        source_ns: event.source_ns,
        sequence: event.sequence,
    };
    let reported = if matches!(event.kind, EventKind::Ground) {
        GroundEvidence::OnGround
    } else {
        GroundEvidence::Unknown
    };
    Ok(if ground_resolution(evidence, order, reported).is_some() {
        PhaseCandidateStatus::Applicable
    } else {
        PhaseCandidateStatus::Stale
    })
}

pub(crate) fn record_non_applicable_phase_count(
    s: &mut Surveillance,
    status: PhaseCandidateStatus,
    count: u64,
) {
    match status {
        PhaseCandidateStatus::Applicable => {}
        PhaseCandidateStatus::Unmatched => {
            s.ground_transitions_unmatched = s.ground_transitions_unmatched.saturating_add(count);
        }
        PhaseCandidateStatus::Stale => {
            s.ground_transitions_stale = s.ground_transitions_stale.saturating_add(count);
        }
    }
}

fn prune_ground_transitions(
    ground: &mut BTreeMap<u32, GroundCausality>,
    live: &BTreeMap<u32, i64>,
) {
    ground.retain(|address, _| live.contains_key(address));
}

/// True while the address's last ground report is under [`GROUND_EXPIRY_NS`] old at `now_ns`
/// (a report stamped up to the allowed 2 s ahead of its receipt has a negative age and holds).
fn ground_is_current(ground: &BTreeMap<u32, GroundCausality>, address: u32, now_ns: i64) -> bool {
    ground.get(&address).is_some_and(|evidence| {
        evidence.state == GroundEvidence::OnGround
            && now_ns.saturating_sub(evidence.latest.source_ns) < GROUND_EXPIRY_NS
    })
}

/// The ground state a block shows, from `GroundCausality::state`. `OnGround` under
/// [`GROUND_EXPIRY_NS`] old shows `OnGround`; an expired one shows `Unknown` (OA-REG-022).
/// `Unknown` (a tie, or a contradicted ground report) shows `Unknown` and does not expire: only a
/// later airborne position or ground report changes it. `Airborne` or no entry shows nothing.
fn ground_for_block(
    ground: &BTreeMap<u32, GroundCausality>,
    address: u32,
    now_ns: i64,
) -> TrafficGround {
    match ground.get(&address).map(|evidence| evidence.state) {
        Some(GroundEvidence::OnGround) => {
            if ground_is_current(ground, address, now_ns) {
                TrafficGround::OnGround
            } else {
                TrafficGround::Unknown
            }
        }
        Some(GroundEvidence::Unknown) => TrafficGround::Unknown,
        Some(GroundEvidence::Airborne) | None => TrafficGround::NotReported,
    }
}

fn ground_state_for_track(
    ground: &BTreeMap<u32, GroundCausality>,
    address: u32,
    now_ns: i64,
) -> u8 {
    if ground_is_current(ground, address, now_ns) {
        oa_ca::ON_GROUND
    } else {
        oa_ca::GROUND_UNKNOWN
    }
}

fn ground_state_for_msaw(ground: &BTreeMap<u32, GroundCausality>, address: u32, now_ns: i64) -> u8 {
    if ground_is_current(ground, address, now_ns) {
        oa_msaw::ON_GROUND
    } else {
        oa_msaw::GROUND_UNKNOWN
    }
}

/// What a report of state `reported` at `order` does to an address's ground evidence: the new
/// latest order and state, or `None` when the report is stale. The later `(source time, sequence)`
/// wins. Two reports at one source time with different states cannot be ordered by the stream:
/// the result is `Unknown`, whichever came first.
fn ground_resolution(
    evidence: &GroundCausality,
    order: CausalOrder,
    reported: GroundEvidence,
) -> Option<(CausalOrder, GroundEvidence)> {
    if order.source_ns == evidence.latest.source_ns && reported != evidence.state {
        return Some((order.max(evidence.latest), GroundEvidence::Unknown));
    }
    (order > evidence.latest).then_some((order, reported))
}

fn advance_if_newer(
    s: &mut Surveillance,
    address: u32,
    order: CausalOrder,
    reported: GroundEvidence,
) -> bool {
    let Some(evidence) = s.ground_transitions.get_mut(&address) else {
        return false;
    };
    let Some((latest, state)) = ground_resolution(evidence, order, reported) else {
        return false;
    };
    evidence.latest = latest;
    evidence.state = state;
    true
}

fn update_position_causality(
    s: &mut Surveillance,
    address: u32,
    order: CausalOrder,
) -> Result<(), String> {
    if s.ground_transitions.contains_key(&address) {
        advance_if_newer(s, address, order, GroundEvidence::Airborne);
        return Ok(());
    }
    if !tracker_live_iter(s.trk()).any(|(live_address, _)| live_address == address) {
        return Ok(());
    }
    if s.ground_transitions.len() >= s.profile.max_tracks {
        let live: BTreeMap<_, _> = tracker_live_iter(s.trk())
            .take(s.profile.max_tracks.saturating_add(1))
            .collect();
        if live.len() > s.profile.max_tracks {
            return Err(ERR_IDENTITY_BUDGET.into());
        }
        prune_ground_transitions(&mut s.ground_transitions, &live);
    }
    if s.ground_transitions.len() >= s.profile.max_tracks {
        return Err("ground causality capacity exhausted".into());
    }
    s.ground_transitions.insert(
        address,
        GroundCausality {
            latest: order,
            state: GroundEvidence::Airborne,
        },
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurveillanceStageError {
    FailedSession,
    SealedTimestamp,
    WrongReceiptOrTimestamp,
    WrongSourceKind,
    InvalidPosition,
    GroundEvidenceCapacity,
}

impl SurveillanceStageError {
    pub fn message(self) -> &'static str {
        match self {
            Self::FailedSession => {
                "surveillance failed; reconstruct from the admitted input prefix"
            }
            Self::SealedTimestamp => "sealed source or receipt timestamp refused",
            Self::WrongReceiptOrTimestamp => "event does not belong to the current receipt cutoff",
            Self::WrongSourceKind => "event kind/source category mismatch",
            Self::InvalidPosition => "position fields are outside the supported input bounds",
            Self::GroundEvidenceCapacity => "ground evidence capacity exhausted",
        }
    }
}

fn valid_track_callsign(callsign: [u8; 8]) -> bool {
    if !callsign.is_ascii() {
        return false;
    }
    let end = callsign
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(callsign.len());
    end > 0
        && callsign
            .get(..end)
            .is_some_and(|value| value.iter().all(u8::is_ascii_alphanumeric))
        && callsign
            .get(end..)
            .is_some_and(|tail| tail.iter().all(|byte| *byte == 0))
}
// A7.2: cold subsystem container; core tables allocate once in their constructors.

// A7.2: cold lengths in the current owned display list, never exported across a module.
#[derive(Clone, Copy)]
struct OverlayBase {
    lines: usize,
    rects: usize,
    circles: usize,
    polylines: usize,
    poly_vertices: usize,
    texts: usize,
    bytes: usize,
    layers: u16,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OverlayPrimitiveCounts {
    pub lines: usize,
    pub rects: usize,
    pub circles: usize,
    pub polylines: usize,
    pub poly_vertices: usize,
    pub texts: usize,
    pub text_bytes: usize,
    pub layers_used: u16,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SurveillanceTextRow {
    /// The row's index in the display list's text table.
    pub row: usize,
    pub text: String,
    pub bounds: TextBounds,
}

/// The row buffers of one frame that do not leave the frame, each sized for `max_tracks` rows: the
/// tracker snapshot, the conflict-alert rows, the terrain-warning rows and the two address lists
/// the frame's accounting reads. Cleared, not freed, at the end of a frame (OA-TRK-421 style
/// buffer sizing; a full buffer is refused as it was).
struct FrameScratch {
    snapshot: TrackOutput,
    ca_rows: Vec<CaTrack>,
    msaw_rows: Vec<oa_msaw::MsawTrack>,
    live_without_row: Vec<u32>,
    live_now: Vec<u32>,
}

impl FrameScratch {
    fn new(max_tracks: usize) -> Self {
        Self {
            snapshot: output_new(max_tracks),
            ca_rows: Vec::with_capacity(max_tracks),
            msaw_rows: Vec::with_capacity(max_tracks),
            live_without_row: Vec::with_capacity(max_tracks),
            live_now: Vec::with_capacity(max_tracks),
        }
    }

    /// Empty, as a new one is: no rows and no overflow count.
    fn clear(&mut self) {
        output_clear(&mut self.snapshot);
        self.snapshot.overflow = 0;
        self.ca_rows.clear();
        self.msaw_rows.clear();
        self.live_without_row.clear();
        self.live_now.clear();
    }
}

/// One live confirmed track as the frame's index holds it: its address, its place in the tracker's
/// slot order (so a repeated address resolves to the later one, as a map insert does) and the
/// time of its newest source.
#[derive(Clone, Copy)]
struct LiveRow {
    address: u32,
    order: usize,
    newest_ns: i64,
}

/// The address-ordered index of a frame: the newest row of each address stamped at the frame
/// time (address, row index), and the live confirmed tracks. Sorted vectors that keep their room
/// between frames, in place of the per-frame maps they replaced (RULESET C3); iteration order is
/// the maps' (ascending address).
struct FrameIndex {
    latest: Vec<(u32, usize)>,
    live: Vec<LiveRow>,
}

impl FrameIndex {
    fn new(max_tracks: usize) -> Self {
        Self {
            latest: Vec::with_capacity(max_tracks),
            live: Vec::with_capacity(max_tracks.saturating_add(1)),
        }
    }

    fn clear(&mut self) {
        self.latest.clear();
        self.live.clear();
    }
}

struct PreparedFrameRows {
    snapshot: TrackOutput,
    ca_rows: Vec<CaTrack>,
    tracks: Vec<ObservedTrack>,
    flags: Vec<u16>,
    msaw_rows: Vec<oa_msaw::MsawTrack>,
    msaw_altitude_source_unknown: u32,
    /// Rows sent to conflict alert with an unknown vertical rate.
    ca_rate_unknown_rows: u32,
    /// The same rows by what the session knew of the aircraft's rate reports ([`rate_cause_name`]).
    ca_rate_unknown_causes: [u32; RATE_CAUSES],
    ca_rate_outcomes: [u32; RATE_OUTCOMES],
    /// Rows sent to the terrain warning with an unknown vertical rate.
    msaw_rate_unknown_rows: u32,
    duplicate_rows_replaced: u32,
    /// Live confirmed tracks that had no row stamped at the frame time, by address.
    live_without_row: Vec<u32>,
    /// Every live confirmed track's address, ascending.
    live_now: Vec<u32>,
}

struct ProductCycleContext<'a, 'policy, 'src> {
    time_ns: i64,
    include_surveillance: bool,
    track_health_period_ns: i64,
    tracks: &'a [ObservedTrack],
    ca_rows: &'a [CaTrack],
    msaw_rows: &'a [oa_msaw::MsawTrack],
    policy_for_track: Option<&'a mut TrafficPolicySelector<'policy>>,
    /// Where the route conformance asks for a track's flight and route; `None` when it is off.
    route_source: Option<&'a mut (dyn crate::route_conform::RouteSource + 'src)>,
    /// Aircraft the nets did not see this frame: told to both nets as rows lost before them.
    tracks_not_shown: u32,
}

struct ProductCycleOutput {
    traffic_block_policies: Option<Vec<oa_display::core::traffic::TrafficBlockPolicy>>,
    /// The altitude-deviation tag of each track in `Deviation`, strictly increasing by address.
    altitude_marks: Vec<BlockAlertMark>,
    msaw: Option<crate::msaw_bridge::RegionalMsawFrame>,
    ca_presented: Vec<oa_ca::Alert>,
    /// Open pairs hidden by an explicit suppression: active, so listed, but never drawn.
    ca_suppressed_open: Vec<oa_ca::Alert>,
    /// Addresses whose 95 % radius the cycle held to the cap (`RCAP` on the scope, OA-CA-004).
    ca_clamped: Vec<u32>,
    ca_closed: Vec<oa_ca::Alert>,
    ca_altitude_lost: Vec<oa_ca::AltLost>,
    ca_suppressed: Vec<oa_safety::inhibit::Suppressed>,
    ca_suppressed_overflow: u64,
    withheld_tracks: u32,
    withheld_alerts: u32,
    withheld_ca_records: u32,
    withheld_msaw_records: u32,
    feeds: Vec<FeedStatus>,
    ca_stats: oa_ca::CycleStats,
    ca_work_short: u64,
    ca_input_short: u64,
}

struct ScopeRenderContext<'a> {
    time_ns: i64,
    include_surveillance: bool,
    ownership: Option<&'a OwnershipStatus>,
    snapshot: &'a TrackOutput,
    tracks: &'a [ObservedTrack],
    ca_presented: &'a [oa_ca::Alert],
    ca_suppressed_open: &'a [oa_ca::Alert],
    ca_clamped: &'a [u32],
    feeds: &'a [FeedStatus],
    traffic_block_policies: Option<&'a [oa_display::core::traffic::TrafficBlockPolicy]>,
    altitude_marks: &'a [BlockAlertMark],
    msaw: Option<&'a crate::msaw_bridge::RegionalMsawFrame>,
}

struct ScopeRenderOutput {
    ca_overlay: Option<CaOverlayStats>,
    safety_stats: SafetyStats,
    msaw_markers: Option<oa_display::core::alert_markers::MarkerStats>,
    traffic_stats: oa_display::core::traffic::TrafficStats,
    digest: [u8; 32],
    displayed: u32,
    off_map: u32,
    warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SurveillanceFrame {
    pub time_ns: i64,
    /// False in the bounded analysis-only profile; `frame_sha256` then hashes tracker and alert
    /// state projection bytes, not a raster image.
    pub raster_rendered: bool,
    /// Aggregate traffic-detail policy actually applied to this frame's raster, when rendered.
    pub traffic_stats: Option<oa_display::core::traffic::TrafficStats>,
    pub tracks: Vec<ObservedTrack>,
    pub flags: Vec<u16>,
    pub frame_sha256: [u8; 32],
    pub ca_open: Vec<oa_ca::Alert>,
    /// OA-CA-035: current CA pair connectors submitted to the scope renderer.
    pub ca_overlay: Option<CaOverlayStats>,
    pub ca_closed: Vec<oa_ca::Alert>,
    pub ca_altitude_lost: Vec<oa_ca::AltLost>,
    /// Per-alert acknowledgement/audit rows retained from the inhibition subsystem.
    pub ca_suppressed: Vec<oa_safety::inhibit::Suppressed>,
    pub ca_suppressed_overflow: u64,
    pub msaw: Option<crate::msaw_bridge::RegionalMsawFrame>,
    pub msaw_markers: Option<oa_display::core::alert_markers::MarkerStats>,
    pub msaw_altitude_source_unknown: u32,
    pub ca_rate_unknown_rows: u32,
    /// [`SurveillanceFrame::ca_rate_unknown_rows`] by cause ([`rate_cause_name`]).
    pub ca_rate_unknown_causes: [u32; RATE_CAUSES],
    /// [`SurveillanceFrame::ca_rate_unknown_rows`] by what [`reported_rate_outcome`] made of the aircraft's
    /// own report ([`rate_outcome_name`]).
    pub ca_rate_outcomes: [u32; RATE_OUTCOMES],
    pub msaw_rate_unknown_rows: u32,
    pub ca_stats: oa_ca::CycleStats,
    pub ca_work_short: u64,
    pub ca_input_short: u64,
    pub tracker_stats: TrackerStats,
    /// What each tracker counter gained since the previous frame.
    pub tracker_stats_delta: TrackerStats,
    /// Aircraft that may be missing from the scope or the nets, and tracks lost.
    pub track_loss: TrackLossFrame,
    pub track_transport_seen_ns: Option<i64>,
    pub track_measurement_seen_ns: Option<i64>,
    /// Source health shared by the display and regional automation mode selector.
    pub feeds: Vec<FeedStatus>,
    /// Safety-layer draw accounting when a scope frame was rendered; absent in analysis-only mode.
    pub safety_stats: Option<SafetyStats>,
    /// Product-specific status. A retained empty/None value is never a healthy no-alert result
    /// when the corresponding product was withheld by the selected/effective mode.
    pub track_product: ProductAvailability,
    pub ca_product: ProductAvailability,
    pub msaw_product: ProductAvailability,
    /// True when the selected/effective regional mode intentionally withheld surveillance products.
    pub surveillance_withheld: bool,
    pub withheld_tracks: u32,
    pub withheld_alerts: u32,
    pub withheld_ca_records: u32,
    pub withheld_msaw_records: u32,
    pub measurement_rejections: u64,
    /// Position reports kept with their altitude dropped because it was outside
    /// [`crate::input::ALTITUDE_MIN_FT`]..=[`crate::input::ALTITUDE_MAX_FT`] (the session total).
    pub altitude_out_of_range: u64,
    /// Tracks the tracker dropped, at their coast limit, over declared feed outages so far.
    pub tracks_dropped_in_outage: u64,
    /// Altitude reports whose aircraft had no room in the barometric evidence table, so its
    /// altitude age is unknown to MSAW (the session total).
    pub baro_table_full: u64,
    /// Confirmed tracks in this frame whose latest report fails the 91.227 bar
    /// (`O_LOW_QUALITY`): tracked and shown, not hidden.
    pub low_quality_tracks: u32,
    /// Tentative (not yet confirmed) tracks at this frame's time: reports the tracker holds but
    /// has not yet confirmed, so they are not in `tracks`.
    pub tentative_tracks: u32,
    /// The first-report symbols: display only, never in `tracks`.
    pub first_reports: FirstReportStats,
    pub ground_transitions_applied: u64,
    pub ground_transitions_unmatched: u64,
    pub ground_transitions_stale: u64,
    pub duplicate_rows_replaced: u32,
    pub displayed: u32,
    pub off_map: u32,
    pub warnings: Vec<String>,
}

/// OA-CA-035 display accounting. No urgency tier is inferred from prediction values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaOverlayStats {
    pub pairs_examined: u32,
    pub pairs_drawn: u32,
    pub pairs_offscreen: u32,
    pub pairs_unlocated: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductUnavailableReason {
    OperatorSelectedFlightDataOnly,
    SurveillanceFeedUnavailable,
    FusionUnavailable,
    /// Tracking failed and the scope is the raw picture (OA-DSP-146).
    TrackingFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductAvailability {
    Available,
    NotConfigured,
    Withheld(ProductUnavailableReason),
}
// A7.2: cold owned frame evidence, retained at most MAX_FRAMES times.

fn err(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

pub(crate) fn regional_status_plan(
) -> Result<oa_display::core::status_strip::RegionalStatusPlan, String> {
    oa_display::core::status_strip::regional_status_plan().map_err(err)
}

/// The strip plan for rows drawn at `sizes`; today's plan at today's sizes.
pub(crate) fn regional_status_plan_for(
    sizes: &TextSizes,
) -> Result<oa_display::core::status_strip::RegionalStatusPlan, String> {
    oa_display::core::status_strip::regional_status_plan_with(sizes).map_err(err)
}

/// The longest age, nanoseconds, at which any consumer takes a barometric altitude: MSAW holds a
/// stale altitude to `stale_hold_s`, which its configuration check bounds by `MAX_LOOK_AHEAD_S`.
/// Older evidence is of no use, so it is dropped.
const BARO_EVIDENCE_MAX_AGE_NS: i64 = oa_msaw::MAX_LOOK_AHEAD_S as i64 * 1_000_000_000;

/// The newest accepted barometric altitude of an aircraft: when it was measured and its value,
/// with what the aircraft's own reports say of its vertical rate.
/// A7.2: cold per-aircraft evidence, bounded by the profile's `max_baro_evidence`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BaroEvidence {
    own: oa_msaw::OwnRate,
}

impl BaroEvidence {
    /// The time of the newest measured altitude, nanoseconds.
    fn source_ns(&self) -> i64 {
        self.own.newest_ns()
    }

    /// The newest measured altitude, feet.
    fn alt_ft(&self) -> i32 {
        self.own.newest_alt_ft()
    }

    /// Whether the rate the newest report carried agrees with the rate of the altitudes
    /// (OA-CA-065): the rate of the change of altitude from the held reference differs from it by no
    /// more than [`RATE_AGREE_FLOOR_FPM`] or [`RATE_AGREE_FRACTION`] of it, whichever is more
    /// (inclusive). None when the report carried no rate or there is no reference four to ten
    /// seconds back to check it against. Not stored: it is worked out from the evidence when asked.
    fn rate_agrees(&self) -> Option<bool> {
        let reported = self.own.reported_fpm_within(self.own.newest_ns(), 0)?;
        let derived = self.own.altitude_rate_fpm()?;
        let limit = RATE_AGREE_FLOOR_FPM.max(RATE_AGREE_FRACTION * f64::from(reported).abs());
        Some((f64::from(reported) - f64::from(derived)).abs() <= limit)
    }
}

/// A reported rate agrees with the rate of the altitudes within the larger of this, feet per
/// minute (OA-CA-065, ours), ...
const RATE_AGREE_FLOOR_FPM: f64 = 1_000.0;
/// ... and this fraction of the reported rate (ours).
const RATE_AGREE_FRACTION: f64 = 0.5;

/// The step of the reported rate the alert is given, feet per minute.
const RATE_Q4_STEP_FPM: i32 = 4;

/// `rate_fpm` in steps of 4 ft/min, rounded to nearest, held inside the range of the field (below
/// [`oa_ca::NO_REPORT_RATE`]).
fn rate_to_q4(rate_fpm: i32) -> i16 {
    let steps = (f64::from(rate_fpm) / f64::from(RATE_Q4_STEP_FPM)).round() as i64;
    i16::try_from(steps.clamp(i64::from(i16::MIN) + 1, i64::from(i16::MAX))).unwrap_or(0)
}

/// The longest age of the newest report at which the aircraft's own rate gives the interval of
/// OA-CA-065, nanoseconds (inclusive): 25 s, so that the 12 s scans of a radar fall inside it twice
/// over (Avila Labs' own value). Above the 99th percentile of the gap between consecutive reports of
/// one aircraft on the 17 November 2026 hour (20 s of 4,053,960 pairs, `regional-nuisance`,
/// [`crate::rate_stats`]); the 99.9th percentile, 43 s, was tried and added about 60,000 nuisance
/// alerts of 416,538 and gained no lead and lost no onset (OA-CA-065).
const REPORT_RATE_GIVEN_NS: i64 = 25_000_000_000;

/// What the margin round a reported vertical rate grows by for each second of the age of the report,
/// feet per minute (OA-CA-065, ours): a climb or descent may be taken up or given up in the seconds
/// since the report. Above the 99th percentile of the change of the reported rate per second between
/// consecutive reports of one aircraft, gaps of at least 1 s, on the 17 November 2026 hour (380 of
/// 2,777,225 pairs; the 99.9th percentile is 1,310, the largest 25,600, and using 1,310 was tried
/// with the 43 s above: see [`REPORT_RATE_GIVEN_NS`]).
const REPORT_RATE_GROWTH_FPM_PER_S: i64 = 500;

/// What [`reported_rate_outcome`] made of the aircraft's own report, as it is counted for the rows
/// of an unknown rate ([`rate_outcome_name`]): the rate is given, the aircraft has no evidence, no
/// report of the newest carried a rate within [`REPORT_RATE_GIVEN_NS`], the altitudes disagree with
/// it, it is a fast rate that is not trusted, or the bound of the row was widened on a fast rate
/// instead (counted by the caller).
pub const RATE_OUTCOMES: usize = 6;

/// The newest vertical rate `address` reported, in steps of 4 ft/min ([`oa_ca::NO_REPORT_RATE`]
/// for none), and the growth of its margin for its age, feet per minute (OA-CA-065), with the index
/// of what was made of the report (into [`RATE_OUTCOMES`]). It is the aircraft's own rate of the
/// same evidence MSAW reads (`OwnRate`), given while its newest report is at most
/// [`REPORT_RATE_GIVEN_NS`] before `time_ns` (inclusive), and only if the altitudes do not disagree
/// with it, and it is not a rate that [`widened_bound_fpm`] puts above the default bound, whether
/// or not it was confirmed: one fast report is not trusted to narrow the range.
fn reported_rate_outcome(s: &Surveillance, address: u32, time_ns: i64) -> ((i16, u16), usize) {
    const NONE: (i16, u16) = (oa_ca::NO_REPORT_RATE, 0);
    let Some(known) = s.baro_seen.get(&address) else {
        return (NONE, 1);
    };
    let Some(rate_fpm) = known.own.rate_fpm_within(time_ns, REPORT_RATE_GIVEN_NS) else {
        return (NONE, 2);
    };
    if known.rate_agrees() == Some(false) {
        return (NONE, 3);
    }
    if widened_bound_fpm(rate_fpm) as f64 > ca_vrate_bound_fpm() {
        return (NONE, 4);
    }
    let age = time_ns.saturating_sub(known.source_ns());
    let growth = (REPORT_RATE_GROWTH_FPM_PER_S * age + 999_999_999) / 1_000_000_000;
    (
        (
            rate_to_q4(rate_fpm),
            u16::try_from(growth).unwrap_or(u16::MAX),
        ),
        0,
    )
}

/// The words for an outcome index of [`reported_rate_outcome`].
pub fn rate_outcome_name(outcome: usize) -> &'static str {
    match outcome {
        0 => "the aircraft's own rate is given, with the margin of its age",
        1 => "no altitude evidence of the aircraft",
        2 => "no rate in the newest report, or the report too old",
        3 => "the altitudes disagree with the reported rate",
        4 => "a fast reported rate, not trusted to narrow the range",
        5 => "the bound is widened on a fast reported rate",
        _ => "",
    }
}

/// What the session gave the conflict alert for a traced address at one frame (row w2-62): for a
/// measurement that follows a pair second by second. Never set by a live session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TraceRow {
    pub time_ns: i64,
    pub address: u32,
    pub alt_ft: f32,
    /// The tracker's rate as the alert read it; not a number when it was unknown.
    pub rate_fpm: f32,
    pub flags: u8,
    pub alt_age_ds: u16,
    pub bound_fpm: u16,
    pub report_rate_q4: i16,
    /// What was made of the aircraft's own report ([`rate_outcome_name`]).
    pub outcome: usize,
}

static TRACE_ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static TRACE: std::sync::Mutex<(Vec<u32>, Vec<TraceRow>)> =
    std::sync::Mutex::new((Vec::new(), Vec::new()));

/// Has the sessions of this process keep what they give the conflict alert for `addresses`, for
/// [`take_measurement_trace`] to return (row w2-62). For a measurement only.
pub fn set_measurement_trace(addresses: &[u32]) {
    if let Ok(mut held) = TRACE.lock() {
        held.0 = addresses.to_vec();
        held.0.sort_unstable();
        held.0.dedup();
        held.1.clear();
    }
    TRACE_ON.store(!addresses.is_empty(), core::sync::atomic::Ordering::Relaxed);
}

fn trace_note(time_ns: i64, ca: &CaTrack, outcome: usize) {
    if let Ok(mut held) = TRACE.lock() {
        if held.0.binary_search(&ca.addr).is_ok() && held.1.len() < 1_000_000 {
            held.1.push(TraceRow {
                time_ns,
                address: ca.addr,
                alt_ft: ca.alt_ft,
                rate_fpm: ca.vrate_fpm,
                flags: ca.flags,
                alt_age_ds: ca.alt_age_ds,
                bound_fpm: ca.bound_fpm,
                report_rate_q4: ca.report_rate_q4,
                outcome,
            });
        }
    }
}

/// The rows kept since the last call, in the order the frames gave them.
pub fn take_measurement_trace() -> Vec<TraceRow> {
    TRACE
        .lock()
        .map(|mut held| std::mem::take(&mut held.1))
        .unwrap_or_default()
}

/// Keeps the newest measured altitude of `address`, and the vertical rate its report carried (if
/// any). A new aircraft with no room in the table is counted and left without evidence, so MSAW
/// reads its altitude age as unknown.
fn note_baro_evidence(
    s: &mut Surveillance,
    address: u32,
    source_ns: i64,
    alt_ft: i32,
    reported_rate_fpm: Option<i32>,
) {
    if let Some(known) = s.baro_seen.get_mut(&address) {
        if source_ns > known.source_ns() {
            let before = known.own.newest_ns();
            let before_fpm = known.own.reported_fpm_within(before, 0);
            s.rate_stats
                .note_pair(before, before_fpm, source_ns, reported_rate_fpm);
            known.own.note(source_ns, alt_ft, reported_rate_fpm);
            if known.rate_agrees() == Some(false) {
                s.rate_disagrees = s.rate_disagrees.saturating_add(1);
            }
        }
    } else if s.baro_seen.len() < s.profile.max_baro_evidence {
        s.baro_seen.insert(
            address,
            BaroEvidence {
                own: oa_msaw::OwnRate::new(source_ns, alt_ft, reported_rate_fpm),
            },
        );
    } else {
        s.baro_table_full = s.baro_table_full.saturating_add(1);
    }
}

/// The age at `time_ns` of the newest accepted altitude of `address`, in tenths of a second
/// rounded up (OA-CA-064). An aircraft with no evidence (none accepted, none kept, or one dated
/// after `time_ns`) is as old as the count goes, which gives the widest span. Position-only
/// reports do not make an altitude younger.
fn altitude_age_ds(s: &Surveillance, address: u32, time_ns: i64) -> u16 {
    let Some(evidence) = s.baro_seen.get(&address) else {
        return u16::MAX;
    };
    match time_ns.checked_sub(evidence.source_ns()) {
        Some(age) if age >= 0 => {
            u16::try_from(age.saturating_add(99_999_999) / 100_000_000).unwrap_or(u16::MAX)
        }
        _ => u16::MAX,
    }
}

/// Keeps the altitude and rate of a position report the tracker took, if it had an altitude.
fn note_event_baro(
    s: &mut Surveillance,
    event: &NormalizedEvent,
    altitude_ft: Option<i32>,
    vertical_rate_fpm: Option<i32>,
) {
    if let Some(alt_ft) = altitude_ft {
        let address = event.identity.aircraft_address;
        note_baro_evidence(s, address, event.source_ns, alt_ft, vertical_rate_fpm);
    }
}

/// Barometric evidence for the radar-keyed tracks of the drain (OA-REG-098). An address-keyed
/// track has its ADS-B reports' altitude and time; a radar-keyed track has none, so MSAW would
/// read its altitude age as unknown. Its Mode C altitude is the row's altitude and the time of
/// the newest measurement applied to it is the row's `meas_ns`, so that is what is noted, only
/// for a row with an altitude. A row whose track last took a plot with no altitude is aged by
/// that plot, not by the altitude: the radar path cannot tell them apart here, and the age is
/// never older than the true one.
fn note_radar_altitude_evidence(s: &mut Surveillance) {
    let Some(radar) = s.fusion.as_mut() else {
        return;
    };
    // The scratch is taken out and put back, so the pass makes no allocation (OA-REG-081).
    let mut found = core::mem::take(&mut radar.altitude_scratch);
    found.clear();
    let out = &s.drain;
    for (i, &addr) in out.addr.iter().enumerate() {
        if addr < oa_track::fusion_params::KEY_RADAR_BASE {
            continue;
        }
        let (Some(&flags), Some(&alt), Some(&meas)) =
            (out.flags.get(i), out.alt_ft.get(i), out.meas_ns.get(i))
        else {
            continue;
        };
        if flags & O_HAS_ALT != 0 && alt.is_finite() && meas != i64::MIN {
            found.push((addr, meas, alt.round() as i32));
        }
    }
    for &(addr, meas, alt) in &found {
        note_baro_evidence(s, addr, meas, alt, None);
    }
    if let Some(radar) = s.fusion.as_mut() {
        radar.altitude_scratch = found;
    }
}

/// Drops the evidence older than any consumer accepts at `now_ns`.
fn prune_baro_evidence(baro_seen: &mut BTreeMap<u32, BaroEvidence>, now_ns: i64) {
    baro_seen.retain(|_, evidence| {
        now_ns
            .checked_sub(evidence.source_ns())
            .is_none_or(|age| age <= BARO_EVIDENCE_MAX_AGE_NS)
    });
}

/// The altitude MSAW judges: the lower of the last measured altitude and the tracker's altitude at
/// the frame time. A climber is not credited with climb that was never measured, and a descent is
/// followed. NaN when the tracker's altitude is not a number.
fn msaw_input_altitude_ft(predicted_ft: f32, measured_ft: i32) -> f32 {
    let measured = measured_ft as f32;
    if predicted_ft.is_nan() {
        f32::NAN
    } else if predicted_ft < measured {
        predicted_ft
    } else {
        measured
    }
}

fn prune_track_callsigns(s: &mut Surveillance, tracks: &[ObservedTrack], now_ns: i64) {
    let max_age_ns = s.tracker_drop_after_ns;
    let table = &mut s.scope_callsigns;
    s.track_callsigns.retain(|address, evidence| {
        let kept = tracks
            .binary_search_by_key(address, |track| track.address)
            .ok()
            .and_then(|index| tracks.get(index))
            .is_some_and(|track| {
                evidence.source_ns == track.newest_source_ns
                    && now_ns
                        .checked_sub(evidence.source_ns)
                        .is_some_and(|age| age >= 0 && age <= max_age_ns)
            });
        if !kept {
            callsigns_remove(table, *address);
        }
        kept
    });
}

/// How the strip names a lost track: its callsign while the tracker held one, else its address.
fn lost_track_label(callsigns: &BTreeMap<u32, TrackCallsignEvidence>, address: u32) -> String {
    if let Some(evidence) = callsigns.get(&address) {
        if valid_track_callsign(evidence.callsign) {
            let end = evidence
                .callsign
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(evidence.callsign.len());
            if let Some(name) = evidence
                .callsign
                .get(..end)
                .and_then(|bytes| core::str::from_utf8(bytes).ok())
            {
                return name.to_owned();
            }
        }
    }
    format!("{address:06X}")
}

pub(crate) fn status_aux_text_rows() -> Result<usize, String> {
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

pub(crate) fn status_aux_text_bytes() -> Result<usize, String> {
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
        .and_then(|bytes| bytes.checked_add(crate::alert_control::NOTICE_MAX_CHARS))
        .and_then(|bytes| bytes.checked_add(NOTE_TEXT_BYTES))
        .ok_or_else(|| "operator status text reservation overflow".into())
}

pub(crate) fn alert_family_text_reservation() -> Result<(usize, usize), String> {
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

/// The fill of this session's input-fed tables, for the fill monitor (OA-REG-083). A fixed count
/// of reads per call, none of them a scan.
pub fn surveillance_fill(s: &Surveillance, out: &mut crate::fill_monitor::FillSamples) {
    use crate::fill_monitor::{FillSample, Table};
    let sample = |used: usize, capacity: usize, refused: u64| FillSample {
        used: used as u64,
        capacity: capacity as u64,
        refused,
    };
    let stats = tracker_stats(s.trk());
    let ended = stats
        .ended
        .iter()
        .fold(0u64, |sum, n| sum.saturating_add(*n));
    let ca = oa_ca::ca_totals(&s.ca);
    let slots = [
        (
            Table::Tracks,
            FillSample {
                used: stats.started.saturating_sub(ended),
                capacity: s.profile.max_tracks as u64,
                refused: stats.capacity_refused,
            },
        ),
        (
            Table::CaCandidates,
            sample(
                oa_ca::ca_buffers(&s.ca).cands.len(),
                s.profile.max_candidate_pairs,
                ca.candidates_dropped,
            ),
        ),
        (
            Table::CaOpenAlerts,
            sample(
                oa_ca::ca_open_len(&s.ca),
                s.profile.max_open_alerts,
                ca.open_dropped,
            ),
        ),
        (
            Table::CaAlertLog,
            sample(s.alerts.items.len(), s.alerts.capacity, s.alerts.overflow),
        ),
        (
            Table::CaEventLog,
            sample(s.events.items.len(), s.events.capacity, s.events.overflow),
        ),
        (
            Table::BaroEvidence,
            sample(
                s.baro_seen.len(),
                s.profile.max_baro_evidence,
                s.baro_table_full,
            ),
        ),
        (
            Table::FirstReports,
            sample(
                s.first_reports.len(),
                s.profile.max_tracks,
                s.first_reports_overflow,
            ),
        ),
    ];
    let (lost_held, lost_cap, lost_replaced) = s.loss.fill();
    let extra = [
        (
            Table::EndedControls,
            sample(
                s.ended_controls.items().len(),
                crate::alert_control::ENDED_CAP,
                oa_safety::inhibit::events_overflow(&s.inhibits),
            ),
        ),
        (
            Table::LostAlertTracks,
            sample(lost_held, lost_cap, lost_replaced),
        ),
    ];
    for (table, value) in slots.into_iter().chain(extra) {
        if let Some(slot) = out.get_mut(table as usize) {
            *slot = value;
        }
    }
    if let Some(ledger) = s.ca_onsets.as_ref() {
        for (table, value) in [Table::CaOnsetOpen, Table::CaOnsetRecords]
            .into_iter()
            .zip(ledger.fill())
        {
            if let Some(slot) = out.get_mut(table as usize) {
                *slot = value;
            }
        }
    }
    if let (Some(msaw), Some(slot)) = (s.msaw.as_ref(), out.get_mut(Table::MsawOpenAlerts as usize))
    {
        *slot = crate::msaw_bridge::regional_msaw_fill(msaw);
    }
}

impl crate::memory_guard::ReservedTables for Surveillance {
    fn visit_tables(
        &mut self,
        visit: &mut dyn FnMut(&'static str, &mut dyn crate::memory_guard::Prefault),
    ) {
        let tables = oa_ca::ca_tables_mut(&mut self.ca);
        visit("ca.scratch", tables.scratch);
        visit("ca.obs", tables.obs);
        visit("ca.cos_lat", tables.cos_lat);
        visit("ca.tan_lat", tables.tan_lat);
        visit("ca.unit", tables.unit);
        visit("ca.speed", tables.speed);
        visit("ca.frames", tables.frames);
        visit("ca.origin_vel", tables.origin_vel);
        visit("ca.keys", tables.keys);
        visit("ca.cands", tables.cands);
        visit("ca.sort_keys", tables.sort_keys);
        visit("ca.open", tables.open);
        visit("ca.alt_prev", tables.alt_prev);
        visit("ca.alt_next", tables.alt_next);
        let log = oa_track::tracker_log_tables_mut(&mut self.tracker);
        visit("tracker.log.addr", &mut log.addr);
        visit("tracker.log.first_ns", &mut log.first_ns);
        visit("tracker.log.confirmed_ns", &mut log.confirmed_ns);
        visit("tracker.log.last_ns", &mut log.last_ns);
        visit("tracker.log.updates", &mut log.updates);
        visit("tracker.log.reason", &mut log.reason);
        self.separation.visit_tables(visit);
        if let Some(radar) = self.fusion.as_mut() {
            visit("fusion", &mut radar.memory_table());
        }
        visit("alerts.items", &mut self.alerts.items);
        visit("events.items", &mut self.events.items);
        visit("drain.t_ns", &mut self.drain.t_ns);
        visit("drain.addr", &mut self.drain.addr);
        visit("drain.ident", &mut self.drain.ident);
        visit("drain.ident_ns", &mut self.drain.ident_ns);
        visit("drain.ident_conflict", &mut self.drain.ident_conflict);
        visit("drain.lat_e7", &mut self.drain.lat_e7);
        visit("drain.lon_e7", &mut self.drain.lon_e7);
        visit("drain.vel_east_mps", &mut self.drain.vel_east_mps);
        visit("drain.vel_north_mps", &mut self.drain.vel_north_mps);
        visit("drain.pos_cov_m2", &mut self.drain.pos_cov_m2);
        visit("drain.vel_cov_m2s2", &mut self.drain.vel_cov_m2s2);
        visit("drain.turn_rate_rps", &mut self.drain.turn_rate_rps);
        visit("drain.alt_ft", &mut self.drain.alt_ft);
        visit("drain.alt_var_ft2", &mut self.drain.alt_var_ft2);
        visit("drain.vrate_fpm", &mut self.drain.vrate_fpm);
        visit("drain.vrate_var_fps2", &mut self.drain.vrate_var_fps2);
        visit("drain.mu_h", &mut self.drain.mu_h);
        visit("drain.mu_v", &mut self.drain.mu_v);
        visit("drain.flags", &mut self.drain.flags);
    }
}

/// As [`Surveillance::trk`], from the two fields, for a caller that borrows others of `s`.
fn tracker_of<'a>(
    fusion: &'a Option<Box<crate::radar_fusion::SessionRadar>>,
    own: &'a Tracker,
) -> &'a Tracker {
    match fusion {
        Some(radar) => radar.tracker(),
        None => own,
    }
}

impl Surveillance {
    /// The tracker the session's tracks live in: the fusion's with radar fusion, else its own.
    fn trk(&self) -> &Tracker {
        match &self.fusion {
            Some(radar) => radar.tracker(),
            None => &self.tracker,
        }
    }
}

/// Replaces the session's tracker by the radar fusion (OA-REG-098). Called once, before the first
/// event of the run. The drain takes the per-row measurement time the fusion's rows carry, the
/// session's own tracker becomes a one-track stub (its tables are released), and the
/// registration notices join the feed list. Refused after a frame, or twice.
pub fn surveillance_attach_radar(
    s: &mut Surveillance,
    sites: &crate::radar_input::RadarSites,
    sites_sha256: [u8; 32],
    options: crate::radar_fusion::RadarFusionOptions,
) -> Result<(), String> {
    if s.fusion.is_some() {
        return Err("radar fusion is already attached".into());
    }
    if s.frames != 0 || s.previous_ns.is_some() {
        return Err("radar fusion is attached before the first frame".into());
    }
    let base = tracker_config_for_profile(s.profile);
    let radar = crate::radar_fusion::SessionRadar::new(sites, sites_sha256, &base, options)?;
    let stub = oa_track::TrackerConfig {
        max_tracks: 1,
        out_capacity: 16,
        log_capacity: 16,
        confirm_pool: 1,
        ..DEFAULT_CONFIG
    };
    s.tracker = tracker_new(&stub).map_err(err)?;
    s.drain = oa_track::output_new_with_meas(s.profile.max_drain_rows);
    let mut radar = radar;
    s.key_renames = key_rename::KeyRenames::with_room()?;
    radar.altitude_scratch = Vec::with_capacity(s.profile.max_drain_rows);
    s.fusion = Some(Box::new(radar));
    Ok(())
}

/// Gives radar rows to the fusion; nothing without one.
pub fn surveillance_offer_radar(s: &mut Surveillance, rows: &[crate::radar_input::RadarRow]) {
    if let Some(radar) = s.fusion.as_mut() {
        radar.offer(rows);
    }
}

/// The key changes applied before the last frame (OA-REG-100); none without radar fusion.
pub fn surveillance_key_renames(s: &Surveillance) -> &[KeyRename] {
    s.key_renames.frame()
}

/// Every key change of the session so far, and the count the record had no room for.
pub fn surveillance_key_rename_log(s: &Surveillance) -> (&[KeyRename], u64) {
    (s.key_renames.all(), s.key_renames.unlogged())
}

/// The digest the last frame's key changes add to its evidence; none when it had none.
pub(crate) fn surveillance_key_rename_evidence(s: &Surveillance) -> Option<[u8; 32]> {
    s.key_renames.frame_evidence()
}

/// The fusion of a run with radar, for its reports.
pub fn surveillance_radar(s: &Surveillance) -> Option<&crate::radar_fusion::SessionRadar> {
    s.fusion.as_deref()
}

pub fn surveillance_new(model: Model, cfg: SurveillanceConfig) -> Result<Surveillance, String> {
    surveillance_new_with_profile(model, cfg, DEFAULT_SURVEILLANCE_PROFILE)
}

/// Starts a replay with a fixed-capacity offline profile. Existing constructors keep the
/// historical small limits; this profile allocates live tables once and retains no frame history.
pub fn surveillance_new_with_profile(
    model: Model,
    cfg: SurveillanceConfig,
    profile: SurveillanceProfile,
) -> Result<Surveillance, String> {
    surveillance_new_with_profile_and_ca(model, cfg, profile, None)
}

/// As [`surveillance_new_with_profile`], with the conflict-alert volumes taken from an issued
/// facility preset and the SHA-256 of its exact bytes. With `None` the session runs on the
/// development settings and conflict alert publishes `Degraded(DevelopmentParameters)` whenever
/// it would otherwise report running.
pub fn surveillance_new_with_profile_and_ca(
    model: Model,
    cfg: SurveillanceConfig,
    profile: SurveillanceProfile,
    preset: Option<(&CaPreset, [u8; 32])>,
) -> Result<Surveillance, String> {
    validate_surveillance_profile(profile)?;
    let tracker_config = tracker_config_for_profile(profile);
    let tracker = tracker_new(&tracker_config).map_err(err)?;
    let scope = new_regional_scope(model, cfg, profile)?;
    let ca_config = regional_ca_config(profile, preset.map(|(p, _)| p));
    let ca_run = CaRunSettings {
        source: if preset.is_some() {
            CaSource::Preset
        } else {
            CaSource::Development
        },
        default_h_m: ca_config.default_volume.h_m,
        default_v_ft: ca_config.default_volume.v_ft,
        look_ahead_ns: ca_config.look_ahead_ns,
        preset_sha256: preset.map(|(_, sha)| sha),
    };
    let ca = ca_new(&ca_config).map_err(err)?;
    Ok(Surveillance {
        tracker,
        fusion: None,
        key_renames: key_rename::KeyRenames::default(),
        drain: output_new(profile.max_drain_rows),
        scope,
        ca,
        alerts: alert_log_new(profile.max_open_alerts).map_err(err)?,
        events: event_log_new(profile.max_tracks).map_err(err)?,
        states: state_table_new(10 * SECOND_NS, 0).map_err(err)?,
        inhibits: Box::new(inhibits_new()),
        ended_controls: Box::new(crate::alert_control::EndedControls::new()),
        alert_policy: crate::alert_control::policy_from_preset(preset.map(|(p, _)| p)),
        seen: [None; 5],
        down: [false; 5],
        track_down: false,
        msaw: None,
        msaw_marker_budget: 0,
        baro_seen: BTreeMap::new(),
        fast_rates: BTreeMap::new(),
        feed_interval: Box::default(),
        rate_stats: Box::default(),
        altitude_out_of_range: 0,
        vertical_rate_out_of_range: 0,
        outage_tracks: None,
        keep_withheld_rows: false,
        withheld_rows: (Vec::new(), Vec::new()),
        withheld_held: false,
        unbuilt: false,
        tracks_dropped_in_outage: 0,
        baro_table_full: 0,
        fast_rates_table_full: 0,
        rate_disagrees: 0,
        track_callsigns: BTreeMap::new(),
        scope_callsigns: Callsigns::default(),
        alt_conform: BTreeMap::new(),
        alt_raised: BTreeMap::new(),
        notice_alt: Vec::new(),
        route_conform: None,
        notice_route: None,
        notice_hold: None,
        notice_codes: None,
        crda: None,
        wake: None,
        sua: None,
        scope_sectors: None,
        pointout_pending: Vec::new(),
        pointout_unrecorded: Vec::new(),
        first_reports: BTreeMap::new(),
        first_reports_enabled: true,
        first_reports_expired: 0,
        first_reports_overflow: 0,
        first_reports_shown: 0,
        ground_transitions: BTreeMap::new(),
        ground_transitions_applied: 0,
        ground_transitions_unmatched: 0,
        ground_transitions_stale: 0,
        track_measurement_seen_ns: None,
        raw: crate::raw_fallback::RawFallback::new(profile.max_tracks),
        measurement_rejections: 0,
        profile,
        tracker_drop_after_ns: tracker_config.drop_after_ns,
        ca_run,
        ca_onsets: None,
        loss: TrackLossState::default(),
        notice_tracks_not_shown: 0,
        notice_isr: 0,
        separation: crate::separation_mode::SeparationMode::new(&ca_config, profile.max_tracks),
        notice_lost_tracks: Vec::new(),
        notice_refused_inputs: None,
        notice_log_stopped: None,
        #[cfg(test)]
        test_hidden_rows: Vec::new(),
        #[cfg(test)]
        test_keep_all_rows: false,
        #[cfg(test)]
        test_force_data_blocks: 0,
        #[cfg(test)]
        test_prepare_error: None,
        #[cfg(test)]
        test_products_error: false,
        previous_ns: None,
        frames: 0,
        completed: true,
        failed: false,
        frame_scratch: None,
        frame_index: None,
        names_scratch: CaNames::new(),
        scene_scratch: SceneMarks::default(),
        overlay_base: None,
        presentation_updates: 0,
        map_labels_yielded: 0,
        data_blocks_not_placed: 0,
        data_blocks_decluttered: 0,
        ownership_clipped: false,
        sizes: TEXT_SIZES_TODAY,
        ownership: None,
        probe_banner: oa_display::core::safety::ProbeBanner::default(),
        priority_text_start: None,
        defer_raster_to_controls: false,
        redraw_check: Vec::new(),
        defer_digests: false,
        traffic_blocks: Vec::new(),
        scope_rows: RowStore::default(),
        block_grid: BlockGrid::new(
            if profile.render_scope {
                profile.max_tracks
            } else {
                0
            },
            profile.frame_width,
            profile.frame_height,
            BLOCK_GRID_TEXT_ENTRIES,
        )?,
        symbol_only_targets: Vec::new(),
        ctl: oa_display::core::ctl_tools::CtlTools::default(),
    })
}

/// The traffic style of a session: the unknown-ownership mark where ownership is configured, and
/// the block size a viewing profile needs. Refused by name when the profile or brightness is bad.
fn traffic_style_for(profile: SurveillanceProfile) -> Result<TrafficStyle, String> {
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

/// The brightness of a session, 100 when none is set.
fn brightness_for(
    profile: &SurveillanceProfile,
) -> Result<oa_display::core::profile::Brightness, String> {
    match profile.brightness_pct {
        None => Ok(oa_display::core::profile::BRIGHTNESS_FULL),
        Some(p) => oa_display::core::profile::brightness_new(p)
            .map_err(|e| format!("brightness refused: {e:?}")),
    }
}

/// Gives up the scope's cached background (one frame of pixels) and the row order that goes with
/// it: every later frame is drawn whole, with the same pixels, a little slower. For a run that
/// holds the scope's memory down and reads no interactive redraw.
pub(crate) fn surveillance_release_scope_background(s: &mut Surveillance) -> Result<(), String> {
    oa_scope_replay::frame::replay_release_static_cache(&mut s.scope).map_err(err)
}

/// The list rows and saved digest states the scope's region redraw has room for: none once the
/// cached background is given up, which no band could be copied from.
pub(crate) fn surveillance_region_redraw_room(s: &Surveillance) -> (usize, usize) {
    oa_scope_replay::frame::replay_incremental_room(&s.scope)
}

/// What the terrain warning's floor lookups did, `None` with no terrain warning or the synthetic
/// terrain.
pub(crate) fn msaw_floor_stats(s: &Surveillance) -> Option<crate::msaw_bridge::floors::FloorStats> {
    s.msaw
        .as_ref()
        .and_then(crate::msaw_bridge::regional_msaw_floor_stats)
}

/// The terrain tiles the terrain warning refused at setup, as `name (reason)`.
pub(crate) fn msaw_refused_tiles(s: &Surveillance) -> Vec<String> {
    s.msaw
        .as_ref()
        .map_or_else(Vec::new, crate::msaw_bridge::regional_msaw_refused_tiles)
}

/// Bytes the scope's cached background holds now: one frame of pixels, or zero once given up.
pub(crate) fn surveillance_scope_background_bytes(s: &Surveillance) -> usize {
    oa_scope_replay::frame::replay_static_cache_bytes(&s.scope)
}

/// Draws the session's brightness into the rasterized frame.
fn apply_session_brightness(s: &mut Surveillance) -> Result<(), String> {
    let b = brightness_for(&s.profile)?;
    oa_display::core::profile::apply_brightness(&s.scope.spec, &mut s.scope.buf, b).map_err(err)
}

/// Every text row a viewing profile sizes, and whether the session draws it at the profile's size
/// yet. Set a row to `true` in the same change that wires it; a profile is refused by name while
/// any row is `false`. The data blocks and their alert tag row follow it through `block_style`.
const PROFILE_ROWS: [(&str, bool); 14] = [
    ("data blocks and alert tag row", true),
    ("traffic notices", false),
    ("safety banner and labels", false),
    ("not-provided and data-age notes", false),
    ("surveillance-lost word", false),
    ("conflict-alert status line", false),
    ("map labels", false),
    ("legend and hidden legend", false),
    ("ownership line", false),
    ("status area", false),
    ("coast list", false),
    ("regional strip rows", false),
    ("alert marker headings", false),
    ("operator mode and console rows", false),
];

/// The rows of [`PROFILE_ROWS`] that do not follow a profile yet, in the refusal's wording.
fn rows_not_following_profile() -> String {
    let rows: Vec<&str> = PROFILE_ROWS
        .iter()
        .filter(|(_, wired)| !wired)
        .map(|(name, _)| *name)
        .collect();
    rows.join(", ")
}

/// Refuses a viewing profile while some rows would ignore it, so nothing half-applied is accepted.
fn refuse_unsupported_viewing_profile(profile: &SurveillanceProfile) -> Result<(), String> {
    let missing = rows_not_following_profile();
    if (profile.pitch_um.is_some() || profile.distance_mm.is_some()) && !missing.is_empty() {
        return Err(format!(
            "viewing profile not supported yet: rows that do not follow it: {missing}"
        ));
    }
    Ok(())
}

fn validate_surveillance_profile(profile: SurveillanceProfile) -> Result<(), String> {
    traffic_style_for(profile)?;
    refuse_unsupported_viewing_profile(&profile)?;
    brightness_for(&profile)?;
    let frame_stride = profile
        .frame_width
        .checked_mul(4)
        .ok_or("surveillance frame stride overflow")?;
    if profile.frame_width == 0 || profile.frame_height == 0 {
        return Err("offline surveillance frame dimensions must be positive".into());
    }
    let frame_spec = oa_display::raster::FrameSpec {
        width: profile.frame_width,
        height: profile.frame_height,
        stride: frame_stride,
    };
    oa_display::raster::check_frame(&frame_spec, oa_display::raster::frame_len(&frame_spec))
        .map_err(err)?;
    if profile.max_tracks == 0 || profile.max_tracks > MAX_OFFLINE_TRACKS {
        return Err("offline surveillance track capacity is outside its bounded contract".into());
    }
    if profile.max_frames == 0
        || profile.max_frames > MAX_OFFLINE_FRAMES
        || profile.max_drain_rows < profile.max_tracks
        || profile.max_drain_rows > MAX_OFFLINE_DRAIN_ROWS
        || profile.max_baro_evidence == 0
        || profile.max_baro_evidence > MAX_OFFLINE_BARO_EVIDENCE
        || profile.max_open_alerts == 0
        || profile.max_open_alerts > (1 << 20)
        || profile.max_candidate_pairs == 0
        || profile.max_candidate_pairs > MAX_OFFLINE_CANDIDATE_PAIRS
        || profile.max_candidate_pairs
            < required_candidate_capacity(profile.max_tracks, profile.max_ca_work_per_frame)
        || profile.max_ca_work_per_frame == 0
        || profile.max_ca_work_per_frame > MAX_OFFLINE_CA_WORK_PER_FRAME
        || profile.max_presentation_updates > MAX_PRESENTATION_UPDATES
        || (profile.render_scope && profile.max_presentation_updates == 0)
        || profile.frozen_limit_ns <= 0
    {
        return Err("offline surveillance profile is outside its bounded capacity contract".into());
    }
    if profile.render_scope {
        let plan = regional_status_plan()?;
        let minimum_width = oa_display::core::status_strip::regional_strip_minimum_width(
            oa_display::core::status_strip::RegionalStripProfile {
                max_data_blocks: profile.max_tracks,
                msaw_marker_budget: None,
                final_monitor_marker_budget: None,
            },
        )
        .map_err(err)?;
        if profile.frame_width < minimum_width {
            return Err(format!(
                "rendered regional strip requires width {minimum_width} px; profile width is {}",
                profile.frame_width
            ));
        }
        let minimum_height = plan.minimum_frame_height_with_selection().map_err(err)?;
        if profile.frame_height < minimum_height {
            return Err(format!(
                "rendered profile height {} is below the status/selection minimum {minimum_height}",
                profile.frame_height
            ));
        }
    }
    Ok(())
}

fn tracker_config_for_profile(profile: SurveillanceProfile) -> oa_track::TrackerConfig {
    let mut tracker_config = oa_track::TrackerConfig {
        max_tracks: profile.max_tracks,
        out_capacity: profile.max_drain_rows,
        log_capacity: tracker_log_capacity(profile.max_tracks, profile.max_drain_rows),
        confirm_pool: profile.max_tracks,
        ..DEFAULT_CONFIG
    };
    if profile.tracker_timing == TrackerTimingProfile::DefaultV1 {
        // Live ADS-B: readsb's own coverage-gap definition, not three one-second intervals.
        tracker_config.init_confirm_window_ns = oa_track::params::ADSB_CONFIRM_WINDOW_NS;
    }
    if profile.tracker_timing == TrackerTimingProfile::ArchivedFixed10_30_120V1 {
        tracker_config.expected_interval_ns = RECORDED_HOUR_EXPECTED_INTERVAL_NS;
        tracker_config.init_interval_ns = RECORDED_HOUR_INIT_INTERVAL_NS;
        tracker_config.init_confirm_window_ns =
            i64::from(tracker_config.init_n).saturating_mul(RECORDED_HOUR_INIT_INTERVAL_NS);
        tracker_config.drop_after_ns = RECORDED_HOUR_DROP_AFTER_NS;
        // The archived timing is the recorded 10/30/120 s one: no longer window for ICAO addresses.
        tracker_config.init_confirm_window_icao_ns = tracker_config.init_confirm_window_ns;
    }
    tracker_config
}

/// The lines the scope's list holds beyond the map and traffic: the selected conflict connector, the
/// plus of every first report, one connector for each open alert, the dashes of the dashed ones and
/// the rings of the alert markers.
const fn interaction_lines(profile: &SurveillanceProfile) -> usize {
    1 + profile.max_tracks * FIRST_REPORT_LINES
        + profile.max_open_alerts
        + CA_DASHED_CONNECTORS * CA_DASHES_PER_CONNECTOR
        + oa_display::core::alert_markers::MAX_ALERT_MARKERS
            * oa_display::core::alert_markers::ALERT_LINES_PER_MARKER
}

/// Where the coast list and the status area stand when they are drawn, and what they need of the
/// frame. The coast list stands below the MSAW list's reserved area and the status area below the
/// CA list's, each from that list's own maximum rows and not its current ones, so nothing moves
/// when an alert appears. The alert lists never move or shrink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FurnitureLayout {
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

/// Pixels between the reserved area of an alert list and the furniture below it. The rows' padded
/// bounds already clear each other by 2 px, and the operator frame (962 by 600) has no pixel to spare.
const FURNITURE_GAP_PX: i32 = 4;

/// The pitch the furniture layout stands on if the alert list's pitch cannot be had: `i32::MAX / 64`
/// (33_554_431), written out so the layout's sums stay inside `i32`. `pitch_px` cannot fail for a
/// `u8` size, so this is a bound, not a value any input reaches.
const PITCH_FALLBACK_PX: i32 = 33_554_431;

pub(crate) fn furniture_layout(top_inset_px: u32) -> FurnitureLayout {
    furniture_layout_with(top_inset_px, &TEXT_SIZES_TODAY)
}

/// [`furniture_layout`] with the alert lists at `sizes.alert_list`: their pitch follows the size,
/// so the coast list and the status area stand lower by what the lists grow.
pub(crate) fn furniture_layout_with(top_inset_px: u32, sizes: &TextSizes) -> FurnitureLayout {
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
/// their own: the height it has at 962 x 600 today. A frame that would leave less keeps the lists
/// drawn over the radar picture as they were (OA-DSP-129).
const ALERT_BAND_MIN_RADAR_PX: u32 = 320;

/// The band under the status strip that holds the two alert lists: their margin, the rows of the
/// longer list (the conflict list's heading, doubt note and eight rows) at the pitch of `size`, and
/// the gap the furniture stands below them.
fn alert_list_band_px(sizes: &TextSizes) -> Result<u32, String> {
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
fn scope_top_inset_px(sizes: &TextSizes, frame_height: u32) -> Result<u32, String> {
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

/// The first pixel row of the alert lists: the status plan's inset, or the scope's own inset when
/// that is smaller. With the band reserved the lists stand in it.
fn alert_list_band_top(
    proj: &oa_display::core::project::Projection,
    sizes: &TextSizes,
) -> Result<i32, String> {
    let status = regional_status_plan_for(sizes)?.top_inset_px();
    i32::try_from(proj.top_inset.min(status)).map_err(|_| "scope inset".to_owned())
}

/// The row pitch of the alert lists at text size `size`: 16 px at 10, growing with the size.
fn alert_list_pitch(size: u8) -> Result<i32, String> {
    oa_display::core::alert_list::pitch_px(size)
        .and_then(|pitch| i32::try_from(pitch).ok())
        .ok_or_else(|| "alert list row pitch overflows".to_owned())
}

/// The padded bounds, left and right, of one text row at `size` of `chars` characters.
/// The line pitch has no part in them for one row, so it is the size alone.
fn furniture_span_px(x_px: i32, size: u8, align: u8, chars: usize) -> (i32, i32) {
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
fn furniture_width_clear(layout: FurnitureLayout, width: i32) -> bool {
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
pub(crate) fn furniture_min_width_px(layout: FurnitureLayout) -> i32 {
    (0..=MAX_FURNITURE_WIDTH_PX)
        .find(|&w| furniture_width_clear(layout, w))
        .unwrap_or(i32::MAX)
}

/// The widest frame the furniture is sized against; a wider one only has more room.
const MAX_FURNITURE_WIDTH_PX: i32 = 8_192;

/// The least frame height that holds the furniture above the footer line: the stamp's padded
/// bounds start 2 px above its anchor. The `SURVEILLANCE LOST` word and its step line, as one unit,
/// must also have a place below the status rows, when they cannot stand clear of them at the
/// centre: the unit's padded bounds begin 2 px below the last row's padded end and run the word's
/// size, the gap, the step line's size and 2 px more.
pub(crate) fn furniture_min_height_px(layout: FurnitureLayout) -> i32 {
    let footer = layout.coast_bottom_px.max(layout.status_bottom_px)
        + oa_scope_replay::frame::STAMP_FROM_BOTTOM_PX
        + 2;
    let notice = layout.status_bottom_px + 2 + 2 + layout.lost_unit_px + 2;
    footer.max(notice)
}

/// Refuses a frame that cannot hold the furniture clear of the alert lists, the notice, the strip
/// and the footer, naming what does not fit, the pixels it needs and the pixels the frame gives.
pub(crate) fn furniture_fits(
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

fn new_regional_scope(
    model: Model,
    cfg: SurveillanceConfig,
    profile: SurveillanceProfile,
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
        oa_scope_replay::frame::replay_release_static_cache(&mut scope).map_err(err)?;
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
            + oa_scope_replay::frame::RAW_FAILURE_BANNER_ROWS,
        text_bytes: status_aux_text_bytes()?
            + profile.max_tracks * oa_display::core::alert_markers::ALERT_TEXT_BYTES_PER_MARKER
            + family_text_bytes
            + profile.max_open_alerts * CA_LABEL_BYTES
            + RAW_FAILURE_TEXT_BYTES,
    };
    let caps = oa_display::traffic::caps_add(&scope.list.caps, &interaction_caps).map_err(err)?;
    scope.list = oa_display::list::list_new(caps).map_err(err)?;
    oa_scope_replay::frame::replay_fit_raster_scratch(&mut scope).map_err(err)?;
    Ok(scope)
}

/// The conflict-alert configuration of a session: the development settings, with the default
/// volume and ordered volumes replaced by the issued facility preset when there is one. The
/// preset's alert-control and inhibit policy has no field in `CaConfig`; the session reads it from
/// the preset for its operator commands (`alert_control::policy_from_preset`).
pub fn regional_ca_config(profile: SurveillanceProfile, preset: Option<&CaPreset>) -> CaConfig {
    let volume = default_regional_volume();
    let mut config = CaConfig {
        max_tracks: profile.max_tracks,
        max_open: profile.max_open_alerts,
        max_candidates: profile.max_candidate_pairs,
        look_ahead_ns: 120 * SECOND_NS,
        hysteresis_ns: 3 * SECOND_NS,
        vrate_bound_fpm: ca_vrate_bound_fpm(),
        work_budget: profile.max_ca_work_per_frame,
        eval_budget: profile.max_candidate_pairs,
        max_speed_mps: 1000.0,
        r95_cap_m: oa_ca::R95_CAP_M,
        grid_band_m: 10_000.0,
        default_volume: volume,
        volumes: [volume; MAX_VOLUMES],
        n_volumes: 0,
    };
    if let Some(preset) = preset {
        ca_preset_apply(&mut config, preset);
    }
    config
}

/// Takes one operator alert-control command (pair or group suppression, area inhibit, or the
/// removal of one) on this session's table, audited before it takes effect. See
/// [`crate::alert_control`].
pub fn surveillance_alert_control(
    s: &mut Surveillance,
    audit: &mut crate::alert_control::AlertControlAudit,
    command: &crate::alert_control::AlertControlCommand,
) -> Result<crate::alert_control::AlertControlReceipt, crate::alert_control::AlertControlRefusal> {
    crate::alert_control::run(
        &mut s.inhibits,
        &mut s.ended_controls,
        ca_open(&s.ca),
        &s.alert_policy,
        s.previous_ns,
        audit,
        command,
    )
}

/// The session clock: the time of the last cutoff, or `None` before the first.
pub(crate) fn surveillance_clock_ns(s: &Surveillance) -> Option<i64> {
    s.previous_ns
}

/// Gives the session a terrain-inhibit duration limit, which no issued preset carries.
#[cfg(test)]
pub(crate) fn surveillance_terrain_limit_for_test(s: &mut Surveillance, limit_ns: i64) {
    if let Some(slot) = s
        .alert_policy
        .max_duration_ns
        .get_mut(oa_safety::net::net_index(NetId::Msaw))
    {
        *slot = Some(limit_ns);
    }
}

/// Puts the end of each pair suppression that ran out or lost its alert on the audit chain.
pub(crate) fn surveillance_audit_ended(
    s: &mut Surveillance,
    audit: &mut crate::alert_control::AlertControlAudit,
) -> Result<(), String> {
    crate::alert_control::audit_ended(&mut s.ended_controls, audit)
}

/// Gives up the pending end records of a session that holds no audit chain.
pub(crate) fn surveillance_discard_ended_audit(s: &mut Surveillance) {
    s.ended_controls.discard_audit();
}

impl Surveillance {
    /// The controls that ended in the last minute, for the tests.
    #[cfg(test)]
    pub(crate) fn ended_controls(&self) -> &crate::alert_control::EndedControls {
        &self.ended_controls
    }
}

/// Starts the onset measurement: from now each frame's open and closed alerts are accounted, and
/// nothing the session publishes changes.
pub(crate) fn surveillance_enable_ca_onsets(s: &mut Surveillance) -> Result<(), String> {
    s.ca_onsets = Some(crate::ca_onset::CaOnsetLedger::new(
        s.profile.max_open_alerts,
    )?);
    Ok(())
}

/// Ends the onset measurement and hands back what it kept; none if it was not started.
pub(crate) fn surveillance_take_ca_onsets(
    s: &mut Surveillance,
) -> Option<crate::ca_onset::CaOnsetReport> {
    s.ca_onsets
        .take()
        .map(crate::ca_onset::CaOnsetLedger::finish)
}

/// The conflict-alert settings this session runs on.
pub(crate) fn surveillance_ca_run_settings(s: &Surveillance) -> CaRunSettings {
    s.ca_run
}

/// Holds the suppressions each net lost to a full log this cycle on the state table before the log
/// is cleared (which zeroes the table's own marks): once a net has lost one, it reads degraded
/// (`SuppressionLogFull`) for the rest of the session, beside whatever else it reports.
pub(crate) fn latch_lost_suppressions(s: &mut Surveillance) {
    for net in oa_safety::net::NETS {
        let lost = oa_safety::inhibit::suppressed_overflow_net(&s.inhibits, net);
        oa_safety::net::state_latch_add(
            &mut s.states,
            net,
            Reason::SuppressionLogFull,
            u32::try_from(lost).unwrap_or(u32::MAX),
        );
    }
}

/// A session on development settings must not read as running: when the cycle reported running,
/// the net is published degraded with `DevelopmentParameters` at the cycle's own time. Any other
/// report (degraded or unavailable for a real reason) is left as the cycle published it. Lost
/// suppressions are held on the state table (`latch_lost_suppressions`) and read beside this
/// reason, not instead of it.
fn degrade_for_development_settings(
    s: &mut Surveillance,
    t_ns: i64,
    cycle_report: NetReport,
) -> Result<(), String> {
    if s.ca_run.source != CaSource::Development || cycle_report != NetReport::Running {
        return Ok(());
    }
    state_report(
        &mut s.states,
        NetId::ConflictAlert,
        NetReport::Degraded {
            reason: Reason::DevelopmentParameters,
            area: oa_safety::net::Area::Whole,
            count: 0,
        },
        t_ns,
        t_ns,
    )
    .map_err(|e| format!("conflict-alert development-settings report refused: {e:?}"))
}

/// How old the report carrying an aircraft's own vertical rate may be for the rate to widen the
/// bound on it, nanoseconds (OA-CA-064): the 5 s of the thinned feeds twice over, so a rate
/// reported once or twice is heard, and a rate older than a manoeuvre lasts is not.
pub const REPORTED_RATE_FRESH_NS: i64 = 10_000_000_000;
/// The margin on a reported vertical rate in the bound on that aircraft, tenths (OA-CA-064): 12 for
/// 1.2, so an aircraft that goes on accelerating its climb or descent for the age of the report is
/// still inside the span.
pub const REPORTED_RATE_MARGIN_TENTHS: i64 = 12;

/// `max(default, 1.2 * |rate|)` rounded up, feet per minute (OA-CA-064).
fn widened_bound_fpm(rate_fpm: i32) -> i64 {
    (i64::from(rate_fpm).abs() * REPORTED_RATE_MARGIN_TENTHS + 9) / 10
}

/// The newest report of an address whose vertical rate is above what the default bound covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FastRate {
    source_ns: i64,
    rate_fpm: i32,
}

/// Keeps the rate the report of `event` gave, whether or not the tracker trusted the rate or the
/// altitude it came with.
fn note_reported_rate(s: &mut Surveillance, event: &NormalizedEvent, rate_fpm: Option<i32>) {
    keep_reported_rate(
        s,
        event.identity.aircraft_address,
        event.source_ns,
        rate_fpm,
    );
}

/// Keeps the newest vertical rate an address reported if it widens the bound (OA-CA-064), and drops
/// the kept one when a newer report gives a rate the default covers. A report without a rate
/// changes nothing; the kept one ages out. A full table counts and refuses a new address, like the
/// altitude table.
fn keep_reported_rate(s: &mut Surveillance, address: u32, source_ns: i64, rate_fpm: Option<i32>) {
    let Some(rate_fpm) = rate_fpm else {
        return;
    };
    let fast = widened_bound_fpm(rate_fpm) as f64 > ca_vrate_bound_fpm();
    let entry = FastRate {
        source_ns,
        rate_fpm,
    };
    match s.fast_rates.get(&address).copied() {
        Some(known) if source_ns > known.source_ns => {
            if fast {
                s.fast_rates.insert(address, entry);
            } else {
                s.fast_rates.remove(&address);
            }
        }
        Some(_) => {}
        None if fast && s.fast_rates.len() < s.profile.max_baro_evidence => {
            s.fast_rates.insert(address, entry);
        }
        None if fast => s.fast_rates_table_full = s.fast_rates_table_full.saturating_add(1),
        None => {}
    }
}

/// Drops the rates too old to widen a bound at `now_ns`.
fn prune_fast_rates(fast_rates: &mut BTreeMap<u32, FastRate>, now_ns: i64) {
    fast_rates.retain(|_, known| {
        now_ns
            .checked_sub(known.source_ns)
            .is_none_or(|age| age <= REPORTED_RATE_FRESH_NS)
    });
}

/// The bound on the unknown vertical rate of `address` at `time_ns` for the conflict alert, feet
/// per minute (OA-CA-064): `max(default, 1.2 * |rate|)` rounded up, when the newest rate the address
/// reported is above what the default covers and its report is at most
/// [`REPORTED_RATE_FRESH_NS`] old; zero (the default) otherwise.
fn own_rate_bound_fpm(s: &Surveillance, address: u32, time_ns: i64) -> u16 {
    let Some(known) = s.fast_rates.get(&address) else {
        return 0;
    };
    match time_ns.checked_sub(known.source_ns) {
        Some(age) if (0..=REPORTED_RATE_FRESH_NS).contains(&age) => {
            u16::try_from(widened_bound_fpm(known.rate_fpm)).unwrap_or(u16::MAX)
        }
        _ => 0,
    }
}

/// The reported vertical rates the altitudes of the aircraft disagreed with, in the session
/// (OA-CA-065; a session total, not a field of the frame, whose text the recorded digests hash).
pub fn rate_disagrees(s: &Surveillance) -> u64 {
    s.rate_disagrees
}

/// Reported vertical rates above what the default bound covers whose aircraft had no room in the
/// table of fast rates, so the aircraft's bound is the default (OA-CA-064; the session total). Apart
/// from `baro_table_full`, and not a field of the frame, whose text the recorded digests hash.
pub fn fast_rates_table_full(s: &Surveillance) -> u64 {
    s.fast_rates_table_full
}

/// The bound of the regional session: the conflict alert default (`oa_ca::DEFAULT_VRATE_BOUND_FPM`,
/// OA-CA-064).
pub const CA_VRATE_BOUND_FPM: f64 = oa_ca::DEFAULT_VRATE_BOUND_FPM;

/// A bound for a measurement run to use in place of [`CA_VRATE_BOUND_FPM`], feet per minute; zero
/// (the default, and every session but a measurement's) is the constant.
static MEASUREMENT_VRATE_BOUND_FPM: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

/// Has the sessions of this process use `fpm` as the default bound on an unknown vertical rate
/// (OA-CA-064), for the sweep of the bound on the recorded hour (row w2-62). Refused outside the
/// range the conflict alert accepts for it. Not for a live session: the adaptation value is
/// [`CA_VRATE_BOUND_FPM`].
pub fn set_measurement_vrate_bound_fpm(fpm: u32) -> Result<(), String> {
    let (low, high) = (oa_ca::MIN_VRATE_BOUND_FPM, oa_ca::MAX_ABS_VRATE_FPM);
    if f64::from(fpm) < low || f64::from(fpm) >= high {
        return Err(format!("the bound {fpm} is outside {low} to {high} ft/min"));
    }
    MEASUREMENT_VRATE_BOUND_FPM.store(fpm, core::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Set by a measurement that is to run without the feed's expected interval (row w2-62), to give
/// the run before the change on the same commit; never set by a live session.
static MEASUREMENT_NO_FEED_INTERVAL: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Has the sessions of this process keep the configured expected interval on every track, as before
/// the feed's interval (row w2-62). For a measurement of the change only.
pub fn set_measurement_no_feed_interval() {
    MEASUREMENT_NO_FEED_INTERVAL.store(true, core::sync::atomic::Ordering::Relaxed);
}

/// The default bound in force: [`CA_VRATE_BOUND_FPM`] unless a measurement set another.
pub(crate) fn ca_vrate_bound_fpm() -> f64 {
    vrate_bound_for(MEASUREMENT_VRATE_BOUND_FPM.load(core::sync::atomic::Ordering::Relaxed))
}

/// The bound for a measurement's setting: none (zero) is the adaptation value.
fn vrate_bound_for(set: u32) -> f64 {
    match set {
        0 => CA_VRATE_BOUND_FPM,
        set => f64::from(set),
    }
}

fn default_regional_volume() -> Volume {
    // Synthetic development settings, retained in the run manifest. They are not FAA minima.
    Volume {
        area: Area::Box {
            lat_min_e7: -900_000_000,
            lat_max_e7: 900_000_000,
            lon_min_e7: -1_800_000_000,
            lon_max_e7: 1_800_000_000,
        },
        alt_lo_ft: -2000,
        alt_hi_ft: 60_000,
        h_m: 1300.0,
        v_ft: 300.0,
    }
}

pub(crate) fn tracker_drop_after_ns(s: &Surveillance) -> i64 {
    s.tracker_drop_after_ns
}

pub(crate) fn surveillance_enable_msaw(
    s: &mut Surveillance,
    service: crate::msaw_bridge::RegionalMsaw,
    marker_budget: usize,
) -> Result<(), String> {
    if s.frames != 0 || s.previous_ns.is_some() || s.msaw.is_some() {
        return Err("MSAW must be configured exactly once before the first frame".into());
    }
    let (stale_ns, future_ns) = crate::msaw_bridge::regional_msaw_net_policy(&service);
    s.states = state_table_new(stale_ns, future_ns).map_err(err)?;
    s.msaw_marker_budget = marker_budget;
    s.msaw = Some(service);
    Ok(())
}

#[cfg(test)]
pub(crate) fn surveillance_set_msaw_marker_budget_for_test(
    s: &mut Surveillance,
    marker_budget: usize,
) {
    s.msaw_marker_budget = marker_budget;
}

pub fn source_index(source: SourceKind) -> usize {
    match source {
        SourceKind::Surveillance => 0,
        SourceKind::Flight => 1,
        SourceKind::Route => 2,
        SourceKind::Weather => 3,
        SourceKind::Adaptation => 4,
    }
}

/// A frame gap over [`MAX_FRAME_GAP_NS`] is accepted only when the outage was declared: every feed
/// that had supplied data is DOWN (a `FEED DOWN` row set at or before the gap's start and not yet
/// cleared by data or UP). Any other long gap is a lost-input refusal.
fn outage_declared(s: &Surveillance) -> bool {
    let mut any = false;
    for (seen, down) in s.seen.iter().zip(s.down.iter()) {
        if seen.is_some() {
            any = true;
            if !*down {
                return false;
            }
        }
    }
    any
}

/// Every refusal `surveillance_begin` can make before it changes anything. The runtime asks this
/// before the first item of a cutoff is applied, so a refused frame time leaves the session whole.
pub(crate) fn surveillance_begin_refusal(s: &Surveillance, time_ns: i64) -> Result<(), String> {
    if s.failed {
        return Err("surveillance failed; reconstruct from the admitted input prefix".into());
    }
    if !s.completed {
        return Err("previous frame has not been completed".into());
    }
    if time_ns <= 0 {
        return Err("frame receipt must be positive".into());
    }
    if time_ns % SECOND_NS != 0 {
        return Err("frame receipt does not match the selected time resolution".into());
    }
    if oa_sealed::in_sealed_window(time_ns) {
        return Err("sealed frame receipt timestamp refused".into());
    }
    if s.frames >= s.profile.max_frames {
        return Err("regional frame capacity exhausted before application".into());
    }
    if let Some(previous) = s.previous_ns {
        let gap = time_ns
            .checked_sub(previous)
            .ok_or("frame time difference overflow")?;
        if gap <= 0 || (gap > MAX_FRAME_GAP_NS && !outage_declared(s)) {
            return Err("frame gap must be positive and at most 60 seconds".into());
        }
    }
    Ok(())
}

pub fn surveillance_begin(s: &mut Surveillance, time_ns: i64) -> Result<(), String> {
    surveillance_begin_refusal(s, time_ns)?;
    if let Some(previous) = s.previous_ns {
        if time_ns - previous > MAX_FRAME_GAP_NS {
            let mut live = Vec::new();
            live.try_reserve_exact(s.profile.max_tracks)
                .map_err(|_| "outage track list allocation refused")?;
            live.extend(tracker_live_iter(s.trk()).map(|(address, _)| address));
            s.outage_tracks = Some(live);
        }
    }
    output_clear(&mut s.drain);
    // The frame reads only the rows stamped at its own time (`prepare_current_frame_rows`), so
    // the table keeps no older row: a long receipt gap's tick rows pass through it, counted in
    // `skipped`, and the table holds one tick of the tracks and the cutoff's update rows
    // ([`frame_drain_rows`]), not the whole gap ([`gap_drain_rows`]).
    s.drain.keep_from_ns = Some(time_ns);
    #[cfg(test)]
    if s.test_keep_all_rows {
        s.drain.keep_from_ns = None;
    }
    s.ground_transitions_applied = 0;
    s.ground_transitions_unmatched = 0;
    s.ground_transitions_stale = 0;
    s.raw.begin_frame(time_ns);
    s.previous_ns = Some(time_ns);
    s.frames += 1; // bounded above before the operation
    s.completed = false;
    s.overlay_base = None;
    s.map_labels_yielded = 0;
    s.data_blocks_not_placed = 0;
    s.notice_tracks_not_shown = 0;
    s.notice_isr = 0;
    s.notice_lost_tracks.clear();
    s.notice_refused_inputs = None;
    s.notice_log_stopped = None;
    s.notice_route = None;
    s.notice_alt.clear();
    s.notice_hold = None;
    s.notice_codes = None;
    if let Some(crda) = s.crda.as_deref_mut() {
        crda.clear();
    }
    if let Some(wake) = s.wake.as_deref_mut() {
        wake.clear();
    }
    s.data_blocks_decluttered = 0;
    s.ownership_clipped = false;
    s.priority_text_start = None;
    s.traffic_blocks.clear();
    s.symbol_only_targets.clear();
    Ok(())
}

/// Read-only event checks, including the bounded evidence map, before tracker or health mutation.
pub fn surveillance_stage_event(
    s: &Surveillance,
    event: &NormalizedEvent,
) -> Result<(), SurveillanceStageError> {
    surveillance_stage_event_at_cutoff(s, event, true)
}

pub(crate) fn surveillance_stage_unbegun_event(
    s: &Surveillance,
    event: &NormalizedEvent,
) -> Result<(), SurveillanceStageError> {
    surveillance_stage_event_at_cutoff(s, event, false)
}

fn surveillance_stage_event_at_cutoff(
    s: &Surveillance,
    event: &NormalizedEvent,
    require_active_frame: bool,
) -> Result<(), SurveillanceStageError> {
    if s.failed {
        return Err(SurveillanceStageError::FailedSession);
    }
    if oa_sealed::in_sealed_window(event.source_ns)
        || oa_sealed::in_sealed_window(event.receipt_ns)
        || oa_sealed::in_sealed_window(event.input_receipt_ns)
    {
        return Err(SurveillanceStageError::SealedTimestamp);
    }
    let receipt_state_invalid = if require_active_frame {
        s.completed || Some(event.receipt_ns) != s.previous_ns
    } else if s.completed {
        s.previous_ns
            .is_some_and(|previous| event.receipt_ns <= previous)
    } else {
        Some(event.receipt_ns) != s.previous_ns
    };
    if receipt_state_invalid
        || event.receipt_ns < 0
        || event.input_receipt_ns < 0
        || event.input_receipt_ns > event.receipt_ns
        || event.source_ns < 0
        || event.source_ns > event.input_receipt_ns
    {
        return Err(SurveillanceStageError::WrongReceiptOrTimestamp);
    }
    let source_matches = match event.kind {
        EventKind::Position { .. } | EventKind::Ground | EventKind::GroundUnknown => {
            event.source == SourceKind::Surveillance
        }
        EventKind::Flight(_) | EventKind::Operator(_) => event.source == SourceKind::Flight,
        EventKind::Route { .. } | EventKind::FiledRoute { .. } | EventKind::ActiveCursor { .. } => {
            event.source == SourceKind::Route
        }
        EventKind::FeedState { .. } => true,
    };
    if !source_matches {
        return Err(SurveillanceStageError::WrongSourceKind);
    }
    if matches!(event.kind, EventKind::Ground | EventKind::GroundUnknown) {
        let address = event.identity.aircraft_address;
        if event.identity.flight_gufi != 0 || address == 0 || address > MAX_AIRCRAFT_ADDRESS {
            return Err(SurveillanceStageError::InvalidPosition);
        }
    }
    if matches!(event.kind, EventKind::Ground) {
        let address = event.identity.aircraft_address;
        if !s.ground_transitions.contains_key(&address)
            && s.ground_transitions.len() >= s.profile.max_tracks
            && tracker_live_iter(s.trk()).any(|(live_address, _)| live_address == address)
        {
            return Err(SurveillanceStageError::GroundEvidenceCapacity);
        }
    }
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        track_callsign,
        accuracy,
        squawk,
        ..
    } = event.kind
    {
        if event.identity.aircraft_address == 0
            || squawk.is_some_and(|code| code > crate::input::MAX_SQUAWK)
            || event.identity.aircraft_address > MAX_AIRCRAFT_ADDRESS
            || !accuracy.is_valid()
            || !(-900_000_000..=900_000_000).contains(&latitude_e7)
            || !(-1_800_000_000..=1_800_000_000).contains(&longitude_e7)
        {
            return Err(SurveillanceStageError::InvalidPosition);
        }
        if track_callsign.is_some_and(|callsign| !valid_track_callsign(callsign)) {
            return Err(SurveillanceStageError::InvalidPosition);
        }
    }
    Ok(())
}

/// An altitude that cannot be a barometric altitude is not used: the position is kept, tracked
/// altitude-unknown, and the rate that pairs with the altitude goes with it. A rate that cannot be a
/// vertical rate is dropped alone: the tracker would refuse the whole report, position included, over
/// it. Each is counted on its own.
fn bound_altitude_and_rate(
    s: &mut Surveillance,
    altitude_ft: Option<i32>,
    vertical_rate_fpm: Option<i32>,
) -> (Option<i32>, Option<i32>) {
    match altitude_ft {
        Some(alt) if !crate::input::altitude_in_bounds(alt) => {
            s.altitude_out_of_range = s.altitude_out_of_range.saturating_add(1);
            (None, None)
        }
        _ => match vertical_rate_fpm {
            Some(rate) if !crate::input::vertical_rate_in_bounds(rate) => {
                s.vertical_rate_out_of_range = s.vertical_rate_out_of_range.saturating_add(1);
                (altitude_ft, None)
            }
            _ => (altitude_ft, vertical_rate_fpm),
        },
    }
}

/// Position reports kept with their vertical rate dropped because it was outside plus or minus
/// [`crate::input::VERTICAL_RATE_MAX_FPM`] (the session total). A getter, not a frame field, so no
/// frame text or hash changes.
pub fn surveillance_vertical_rate_out_of_range(s: &Surveillance) -> u64 {
    s.vertical_rate_out_of_range
}

/// Offers a report ([`offer_unless_it_panics`]), tells the raw picture what became of it and counts
/// the tracker's shadow scans (the fusion's are its own). Returns whether the report was queued.
fn offer_and_answer(
    s: &mut Surveillance,
    measurement: &Measurement,
    injected: bool,
    before: &TrackerStats,
    shadow_before: (u64, u64),
) -> bool {
    let in_fusion = s.fusion.is_some();
    let (queued, applied) = offer_unless_it_panics(s, measurement, injected, in_fusion);
    let after = *tracker_stats(s.trk());
    note_raw_answer(
        &mut s.raw,
        (injected, applied),
        in_fusion.then_some(queued),
        before,
        &after,
    );
    if !in_fusion {
        note_shadow_scans(&s.tracker, shadow_before);
    }
    queued
}

/// Offers a report to the tracker or the fusion. A tracker (or fusion) that panics on a report is
/// a failed tracker: the frame is the raw picture. Returns `(queued, applied)`: whether the report
/// was taken in (the tracker always takes it; the fusion may refuse it) and whether that ran
/// without a panic. A report the drill refused (`injected`) is offered to neither.
fn offer_unless_it_panics(
    s: &mut Surveillance,
    measurement: &Measurement,
    injected: bool,
    in_fusion: bool,
) -> (bool, bool) {
    if injected {
        (true, true)
    } else if in_fusion {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            apply_measurement(s, measurement)
        })) {
            Ok(queued) => (queued, true),
            Err(_) => (false, false),
        }
    } else {
        (
            true,
            update_unless_it_panics(&mut s.tracker, &mut s.drain, measurement),
        )
    }
}

/// Whether the tracker took a report: it applied it, started a track or re-filtered one.
/// Applies a measurement to the tracker; false when the tracker panicked on it, which makes the
/// frame the raw picture (OA-DSP-146).
fn update_unless_it_panics(
    tracker: &mut oa_track::Tracker,
    drain: &mut TrackOutput,
    measurement: &Measurement,
) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tracker_update(tracker, measurement, drain);
    }))
    .is_ok()
}

/// Tells the raw picture what became of the report just offered: `(injected, applied)` are whether
/// the drill refused it and whether the tracker ran without a panic.
///
/// `fusion_queued` is the fusion's answer when the session runs the radar fusion: the fusion
/// queues a report and applies it when its time bucket completes, so its counters do not move at
/// the offer and cannot say whether it was taken. Queued is taken; not queued (a full queue, or a
/// panic) is refused.
fn note_raw_answer(
    raw: &mut crate::raw_fallback::RawFallback,
    (injected, applied): (bool, bool),
    fusion_queued: Option<bool>,
    before: &TrackerStats,
    after: &TrackerStats,
) {
    if !applied {
        raw.note_fault();
    }
    // A report the tracker was offered (or the drill dropped before it counted anything) that moved
    // none of the counters that say what became of it is a loss no reason explains. LIMIT: the
    // fusion queues a report and applies it when its bucket completes, so it has no count to read
    // here and a partial failure under it is not detected (RAW-FALLBACK-HOLES). A refusal the drill
    // counts is explained, and a tracker that panicked is the fault already counted.
    let silent = fusion_queued.is_none() && applied && !injected && counters_unmoved(before, after);
    if silent || raw.last_was_silent_drop() {
        raw.note_unexplained();
        if silent {
            raw.note_unexplained_moved(&other_counters_moved(before, after));
        }
    }
    raw.note_offered(match (injected, fusion_queued) {
        (true, _) | (false, Some(false)) => Offer::Refused,
        (false, Some(true)) => Offer::Taken,
        (false, None) => raw_outcome(before, after),
    });
}

/// Whether the tracker moved none of the counters that say what became of a report: the ones
/// [`raw_outcome`] reads (taken, duplicate, late, held), every refusal (by validation, a jump,
/// a numerical failure, a full table), and the restart or expiry of a tentative candidate by the
/// report (`init_implausible`, `init_window_expired`: the report was handled, measured on the real
/// hour as the whole of what moved for the reports no other counter explained). It neither took the report nor counted a reason for leaving
/// it. Movements of other counters (ticks, rows computed, tracks ended or confirmed, restarts of a
/// tentative track) are not an account of the report and do not count.
fn counters_unmoved(before: &TrackerStats, after: &TrackerStats) -> bool {
    after.applied == before.applied
        && after.started == before.started
        && after.refiltered == before.refiltered
        && after.resyncs == before.resyncs
        && after.duplicates == before.duplicates
        && after.late_window == before.late_window
        && after.late_ring == before.late_ring
        && after.time_held == before.time_held
        && after.time_future_dropped == before.time_future_dropped
        && after.init_implausible == before.init_implausible
        && after.init_window_expired == before.init_window_expired
        && after.refused == before.refused
        && after.jump_rejected == before.jump_rejected
        && after.numerical_refused == before.numerical_refused
        && after.capacity_refused == before.capacity_refused
        && after.moves_internal_refused == before.moves_internal_refused
        && after.moves_decision_rejected == before.moves_decision_rejected
}

/// The tracker counters other than the disposition ones, one list for both the names and the flags
/// of [`other_counters_moved`], so the two cannot differ in length or order: what moved for a report
/// no disposition counter explains (a diagnostic of the scale tool's report, OA-DSP-146).
macro_rules! other_counters {
    ($callback:ident) => {
        $callback!(
            ident_conflicts,
            replayed,
            alt_rejected,
            alt_geometric_skipped,
            confirmed,
            init_implausible,
            init_window_expired,
            init_window_extended,
            speed_implausible,
            moves_alt_restarted,
            ticks,
            ticks_skipped,
            rows_computed,
            rows_unrepresentable,
            rows_uncertain,
            nan_covariance,
            velocity_gated,
            time_steps,
            time_held_applied,
            time_steps_back,
            time_sensor_evicted,
            moves_unconfirmed,
            moves_confirmed,
            moves_rolled_back,
            moves_undecided,
            moves_decision_rejected,
            moves_late,
            moves_rollback_lost_late,
            moves_abandoned_ended,
            moves_abandoned_restarted,
            moves_abandoned_resync,
            moves_abandoned_demoted,
            moves_old_path_votes,
            moves_old_path_unpredictable,
            moves_resync_marked,
            move_no_snapshot,
            move_widen_failed,
            moves_internal_refused,
            moves_peak_active,
            nis_n,
            ended,
        )
    };
}

macro_rules! other_counter_names {
    ($($field:ident),* $(,)?) => {
        [$(stringify!($field)),*]
    };
}

/// Names of the tracker counters other than the disposition ones, in the order
/// [`other_counters_moved`] reports them.
pub(crate) const OTHER_COUNTER_NAMES: [&str; 41] = other_counters!(other_counter_names);

/// Which of [`OTHER_COUNTER_NAMES`] moved between `before` and `after`.
fn other_counters_moved(
    before: &TrackerStats,
    after: &TrackerStats,
) -> [bool; crate::raw_fallback::MOVED_SLOTS] {
    let mut moved = [false; crate::raw_fallback::MOVED_SLOTS];
    let mut at = 0;
    macro_rules! note {
        ($($field:ident),* $(,)?) => {$(
            if let Some(slot) = moved.get_mut(at) {
                *slot = after.$field != before.$field;
            }
            at += 1;
        )*};
    }
    other_counters!(note);
    debug_assert_eq!(at, OTHER_COUNTER_NAMES.len());
    moved
}

/// What the tracker did with the report it was just offered, as the raw picture's decision reads
/// it. Only a refusal that is a failure to take a report it should have taken is `Refused`: a
/// duplicate, a late report and one held by the time gate are what a reconnect replay or a clock
/// step looks like, and are counted apart. A report that changed no counter at all was not taken
/// and is not explained, so it is `Refused`.
fn raw_outcome(before: &TrackerStats, after: &TrackerStats) -> Offer {
    if after.applied > before.applied
        || after.started > before.started
        || after.refiltered > before.refiltered
        || after.resyncs > before.resyncs
    {
        Offer::Taken
    } else if after.duplicates > before.duplicates {
        Offer::Duplicate
    } else if after.late_window > before.late_window || after.late_ring > before.late_ring {
        Offer::Late
    } else if after.time_held > before.time_held
        || after.time_future_dropped > before.time_future_dropped
    {
        Offer::Held
    } else {
        Offer::Refused
    }
}

/// A step back of the source clock drops what was kept per address.
fn clear_after_time_step_back(s: &mut Surveillance) {
    s.first_reports.clear();
    s.baro_seen.clear();
    s.fast_rates.clear();
    s.track_callsigns.clear();
    s.scope_callsigns = Callsigns::default();
    s.alt_conform.clear();
    s.ground_transitions.clear();
}

/// Decides, once for the frame at `time_ns`, whether tracking has failed and the scope is the raw
/// picture (OA-DSP-146). Call after the frame's events are applied and before it is finished.
///
/// `enabled` is false when the console did not select surveillance: it shows none, so it shows no
/// raw picture either, and a picture in force ends (logged as a mode change).
pub fn surveillance_evaluate_tracking(s: &mut Surveillance, time_ns: i64, enabled: bool) -> bool {
    s.raw.evaluate(time_ns, enabled)
}

/// The raw picture's counts and log.
pub fn surveillance_raw_fallback(s: &Surveillance) -> &crate::raw_fallback::RawFallback {
    &s.raw
}

/// Makes the tracker refuse every position report while `on` (a drill of the step-down; the
/// reports still reach the raw picture).
pub fn surveillance_inject_tracker_failure(s: &mut Surveillance, on: bool) {
    s.raw.set_injected_failure(on);
}

/// Makes the tracker silently drop one position report in `every` while `every` is above 0 (a drill
/// of a partial failure; the reports still reach the raw picture).
pub fn surveillance_inject_partial_failure(s: &mut Surveillance, every: u32) {
    s.raw.set_injected_drop(every);
}

/// Makes the radar fusion silently drop one report (ADS-B or plot) in `every` where it applies it
/// while `every` is above 0 (a drill of a partial failure of the fusion); nothing without a radar.
pub fn surveillance_inject_fusion_drill(s: &mut Surveillance, every: u32) {
    if let Some(radar) = s.fusion.as_mut() {
        radar.set_drill(every);
    }
}

/// Makes the tracker's output for each frame unbuildable while `on` (a drill of the step-down
/// when the frame's rows cannot be built).
pub fn surveillance_inject_output_failure(s: &mut Surveillance, on: bool) {
    s.raw.set_injected_build_failure(on);
}

/// Adds the shadow-scan checks the tracker made since `before` to the step's stage counts.
fn note_shadow_scans(tracker: &oa_track::Tracker, before: (u64, u64)) {
    let after = oa_track::tracker_shadow_scan_counts(tracker);
    stage_clock::count_shadow(
        after.0.saturating_sub(before.0),
        after.1.saturating_sub(before.1),
    );
}

pub fn surveillance_event(s: &mut Surveillance, event: &NormalizedEvent) -> Result<(), String> {
    surveillance_stage_event(s, event).map_err(|error| error.message().to_owned())?;
    match event.kind {
        EventKind::FeedState { available, .. } => {
            let index = source_index(event.source);
            *s.down.get_mut(index).ok_or("source index")? = !available;
            *s.seen.get_mut(index).ok_or("source index")? = Some(event.receipt_ns);
            if event.source == SourceKind::Surveillance {
                s.track_down = !available;
            }
        }
        EventKind::Position {
            latitude_e7,
            longitude_e7,
            altitude_ft,
            east_mmps,
            north_mmps,
            vertical_rate_fpm,
            track_callsign,
            accuracy,
            squawk,
        } => {
            let index = source_index(event.source);
            *s.seen.get_mut(index).ok_or("source index")? = Some(event.receipt_ns);
            *s.down.get_mut(index).ok_or("source index")? = false;
            let (altitude_ft, vertical_rate_fpm) =
                bound_altitude_and_rate(s, altitude_ft, vertical_rate_fpm);
            let before = *tracker_stats(s.trk());
            let shadow_before = oa_track::tracker_shadow_scan_counts(&s.tracker);
            let in_fusion = s.fusion.is_some();
            // The track's last update before this report, for the gap the feed's interval reads.
            let last_before = tracker_last_update_ns(s.trk(), event.identity.aircraft_address);
            // The report's own noise (never a fixed value), in variances of metres squared.
            let pos_sigma_m = f64::from(accuracy.pos_sigma_mm) / 1000.0;
            let vel_sigma_mps = f64::from(accuracy.vel_sigma_mmps) / 1000.0;
            let pos_var = (pos_sigma_m * pos_sigma_m) as f32;
            let vel_var = (vel_sigma_mps * vel_sigma_mps) as f32;
            let measurement_flags = (if accuracy.has_velocity { M_HAS_VEL } else { 0 })
                | (if accuracy.low_quality {
                    M_LOW_QUALITY
                } else {
                    0
                });
            let measurement = Measurement {
                toa_ns: event.source_ns,
                pos_cov_m2: [pos_var, 0.0, pos_var],
                vel_cov_m2s2: [vel_var, 0.0, vel_var],
                vel_east_mps: east_mmps as f32 / 1000.0,
                vel_north_mps: north_mmps as f32 / 1000.0,
                lat_e7: latitude_e7,
                lon_e7: longitude_e7,
                alt_ft: altitude_ft.unwrap_or(NONE_I32),
                vrate_fpm: vertical_rate_fpm.unwrap_or(NONE_I32),
                addr: event.identity.aircraft_address,
                alt_quant_ft: 25,
                sensor: 1,
                // The tracker keeps the newest observed code with its source time, does not
                // clear it on a report without one, and drops it with the track. Absent is
                // `NO_IDENT`, never a 0000 placeholder.
                ident: squawk.unwrap_or(NO_IDENT),
                flags: measurement_flags,
                category: 0,
                vel_lag_s: accuracy.vel_lag_ms as f32 / 1000.0,
            };
            // A drill makes the tracker take nothing, as a failed one would.
            let at = (event.source_ns, event.receipt_ns, latitude_e7, longitude_e7);
            let injected = s.raw.note_report(event.identity.aircraft_address, at);
            let queued = offer_and_answer(s, &measurement, injected, &before, shadow_before);
            let after = *tracker_stats(s.trk());
            s.loss
                .note_measurement(&before, &after, event.identity.aircraft_address);
            if !queued {
                s.loss.note_refused(event.identity.aircraft_address);
            }
            // Clock epochs and filter/slot reconstruction invalidate a cached altitude's
            // identity. A source timestamp from the previous generation must not make a
            // restarted filter's older observation appear younger. Re-filtering is handled
            // conservatively: only this accepted altitude can seed new freshness evidence.
            note_first_report(s, event, (latitude_e7, longitude_e7), &before, &after);
            if after.time_steps_back > before.time_steps_back {
                clear_after_time_step_back(s);
            } else if after.started > before.started
                || after.init_implausible > before.init_implausible
                || after.init_window_expired > before.init_window_expired
                || after.resyncs > before.resyncs
                || after.refiltered > before.refiltered
            {
                s.baro_seen.remove(&event.identity.aircraft_address);
                s.fast_rates.remove(&event.identity.aircraft_address);
                track_callsign_drop(s, event.identity.aircraft_address);
                s.alt_conform.remove(&event.identity.aircraft_address);
            }
            update_position_causality(
                s,
                event.identity.aircraft_address,
                CausalOrder {
                    source_ns: event.source_ns,
                    sequence: event.sequence,
                },
            )?;
            if !queued || measurement_rejected(before, after) {
                s.measurement_rejections = s.measurement_rejections.saturating_add(1);
            } else if (in_fusion && !injected)
                || after.applied > before.applied
                || after.started > before.started
                || after.resyncs > before.resyncs
                || after.refiltered > before.refiltered
            {
                // A time-gate-held report is transport evidence, not an applied observation.
                // Read actual accepted tracker time instead of assuming this offered event won.
                let accepted = accepted_ns(s, event.source_ns);
                if accepted != i64::MIN {
                    s.track_measurement_seen_ns = Some(accepted);
                }
                s.track_down = false;
                // The report is the track's newest when the track's own newest update is its time;
                // the tracker's newest of all is the newest of other tracks too, which reports of
                // other aircraft arriving out of source order make later than this one.
                // Where no track has had a later update than this report's time, this track's own
                // is this time: the tracker's newest of all answers without a lookup of the track.
                let newest_of_track = if s.fusion.is_none() && accepted == event.source_ns {
                    #[cfg(test)]
                    assert_eq!(
                        tracker_last_update_ns(&s.tracker, event.identity.aircraft_address),
                        Some(event.source_ns),
                        "the newest of all tracks is this report's time but the track's is not"
                    );
                    true
                } else {
                    tracker_last_update_ns(&s.tracker, event.identity.aircraft_address)
                        == Some(event.source_ns)
                };
                if newest_of_track {
                    track_callsign_note(
                        s,
                        event.identity.aircraft_address,
                        track_callsign,
                        event.source_ns,
                    );
                }
                if after.alt_rejected == before.alt_rejected {
                    note_event_baro(s, event, altitude_ft, vertical_rate_fpm);
                }
                note_reported_rate(s, event, vertical_rate_fpm);
                note_feed_gap(s, event, last_before, after.applied > before.applied);
            }
        }
        EventKind::Ground => apply_ground_event(s, event)?,
        EventKind::GroundUnknown => {
            // This report has valid source order but no geometry fit for the tracker. It may
            // replace older ground evidence with `Unknown` only; it is not a health or filter update.
            apply_ground_unknown_event(s, event);
        }
        EventKind::Operator(_) => {}
        _ => {
            let index = source_index(event.source);
            *s.seen.get_mut(index).ok_or("source index")? = Some(event.receipt_ns);
            *s.down.get_mut(index).ok_or("source index")? = false;
        }
    }
    Ok(())
}

/// Reads the gap an applied report closed on its track into the feed's expected interval, and gives
/// the track the feed's figure (row w2-62, OA-TRK-012). Only for the default timing profile, whose
/// interval is the configured one second, and only for a track the radar fusion does not set the
/// interval of; a feed with too few gaps leaves the configured interval.
fn note_feed_gap(
    s: &mut Surveillance,
    event: &NormalizedEvent,
    last_before: Option<i64>,
    applied: bool,
) {
    if s.profile.tracker_timing != TrackerTimingProfile::DefaultV1
        || MEASUREMENT_NO_FEED_INTERVAL.load(core::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    if applied {
        if let Some(last) = last_before {
            s.feed_interval
                .note_gap(event.receipt_ns, event.source_ns.saturating_sub(last));
        }
    } else {
        s.feed_interval.advance(event.receipt_ns);
    }
    if s.fusion.is_none() {
        tracker_set_expected_interval(
            &mut s.tracker,
            event.identity.aircraft_address,
            s.feed_interval.interval_ns(),
        );
    }
}

/// The seconds in which the hold to 1 to 15 s raised the feed's figure, lowered it, and the seconds
/// in which a figure was read at all (row w2-62; session counters, not fields of the frame).
pub fn feed_hold_counts(s: &Surveillance) -> (u64, u64, u64) {
    s.feed_interval.hold_counts()
}

/// The histograms of the change of a reported rate and of the gap between reports (row w2-62).
pub fn rate_stats(s: &Surveillance) -> &crate::rate_stats::RateStats {
    &s.rate_stats
}

/// The expected report interval of the surveillance feed now, nanoseconds (zero while the window
/// holds too few gaps and the configured interval stands), and the seconds in which the hold to 1 to
/// 15 s changed it (row w2-62). Counters read from the session, not fields of the frame, whose
/// text the recorded digests hash.
pub fn feed_expected_interval(s: &Surveillance) -> (i64, u64) {
    (s.feed_interval.interval_ns(), s.feed_interval.clamped())
}

/// Gives a position report to the tracker, or to the radar fusion that stands for it. The fusion
/// applies the report when its second completes, so the tracker's counters do not move here and
/// the evidence of the report is noted as for an applied one (OA-REG-098).
/// With the fusion, returns whether it queued the report; the tracker's refusals are read from
/// its counters, so that case returns true.
fn apply_measurement(s: &mut Surveillance, measurement: &Measurement) -> bool {
    match s.fusion.as_mut() {
        Some(radar) => radar.adsb(measurement),
        None => {
            tracker_update(&mut s.tracker, measurement, &mut s.drain);
            true
        }
    }
}

/// The time of the report the tracker took, as the tracker says; with the fusion, the report's own.
fn accepted_ns(s: &Surveillance, offered_ns: i64) -> i64 {
    if s.fusion.is_some() {
        offered_ns
    } else {
        tracker_newest_update_ns(&s.tracker)
    }
}

fn apply_ground_event(s: &mut Surveillance, event: &NormalizedEvent) -> Result<(), String> {
    let address = event.identity.aircraft_address;
    let matched = tracker_live_iter(s.trk()).any(|(live_address, _)| live_address == address);
    if !matched {
        s.ground_transitions_unmatched = s.ground_transitions_unmatched.saturating_add(1);
        return Ok(());
    }
    let order = CausalOrder {
        source_ns: event.source_ns,
        sequence: event.sequence,
    };
    if !s.ground_transitions.contains_key(&address) {
        return Err("matched track has no bounded ground-causality entry".into());
    }
    if !advance_if_newer(s, address, order, GroundEvidence::OnGround) {
        s.ground_transitions_stale = s.ground_transitions_stale.saturating_add(1);
        return Ok(());
    }
    s.ground_transitions_applied = s.ground_transitions_applied.saturating_add(1);
    Ok(())
}

fn apply_ground_unknown_event(s: &mut Surveillance, event: &NormalizedEvent) {
    let address = event.identity.aircraft_address;
    let order = CausalOrder {
        source_ns: event.source_ns,
        sequence: event.sequence,
    };
    advance_if_newer(s, address, order, GroundEvidence::Unknown);
}

fn measurement_rejected(before: TrackerStats, after: TrackerStats) -> bool {
    after.refused != before.refused
        || after.duplicates != before.duplicates
        || after.late_window != before.late_window
        || after.late_ring != before.late_ring
        || after.jump_rejected != before.jump_rejected
        || after.numerical_refused != before.numerical_refused
        || after.capacity_refused != before.capacity_refused
}

fn required<T: Copy>(v: &[T], index: usize) -> Result<T, String> {
    v.get(index)
        .copied()
        .ok_or_else(|| "inconsistent tracker output columns".into())
}

fn replace_latest_row(
    last: &mut BTreeMap<u32, usize>,
    address: u32,
    index: usize,
    max_tracks: usize,
) -> Result<bool, String> {
    let replaced = last.contains_key(&address);
    if !replaced && last.len() >= max_tracks {
        return Err(ERR_TRACK_CAPACITY.into());
    }
    last.insert(address, index);
    Ok(replaced)
}

/// The newest row of each address stamped at the frame time, as `(address, row index)` ascending
/// by address, written into `latest` (empty, with its room); the number of rows a later row of the
/// same address replaced. Refused as before: a row the columns do not have, and more addresses
/// than `max_tracks`. Rows are gathered and sorted in place; only when more rows than `max_tracks`
/// are stamped at the frame time, or a column is short, is the exact map walk used instead (it
/// allocates), so that every refusal is the one it always was.
fn index_current_rows(
    latest: &mut Vec<(u32, usize)>,
    frame_output: &TrackOutput,
    time_ns: i64,
    max_tracks: usize,
    hidden: impl Fn(u32) -> bool,
) -> Result<u32, String> {
    // C7: no more than MAX_DRAIN_ROWS records are scanned; only the current tick is admitted.
    let mut in_room = true;
    for (i, &time) in frame_output.t_ns.iter().enumerate() {
        if time != time_ns {
            continue;
        }
        let Ok(address) = required(&frame_output.addr, i) else {
            in_room = false;
            break;
        };
        if hidden(address) {
            continue;
        }
        if latest.len() >= max_tracks {
            in_room = false;
            break;
        }
        latest.push((address, i));
    }
    if !in_room {
        latest.clear();
        let mut last = BTreeMap::new();
        let mut replaced = 0u32;
        for (i, &time) in frame_output.t_ns.iter().enumerate() {
            if time == time_ns {
                let address = required(&frame_output.addr, i)?;
                if hidden(address) {
                    continue;
                }
                if replace_latest_row(&mut last, address, i, max_tracks)? {
                    replaced = replaced.saturating_add(1);
                }
            }
        }
        latest.extend(last);
        return Ok(replaced);
    }
    let rows = latest.len();
    latest.sort_unstable();
    // Rows sort by (address, index): of a repeated address the last survives.
    latest.dedup_by(|later, kept| {
        let same = later.0 == kept.0;
        if same {
            *kept = *later;
        }
        same
    });
    Ok(u32::try_from(rows - latest.len()).unwrap_or(u32::MAX))
}

/// The live confirmed tracks as `(address, newest source time)` pairs, ascending by address, in
/// `live` (empty, with its room). A repeated address keeps its later pair. At most `max_tracks + 1`
/// pairs are read, so more than `max_tracks` addresses is refused without reading the rest.
fn index_live_tracks(
    live: &mut Vec<LiveRow>,
    tracks: impl Iterator<Item = (u32, i64)>,
    max_tracks: usize,
) -> Result<(), String> {
    live.extend(tracks.take(max_tracks.saturating_add(1)).enumerate().map(
        |(order, (address, newest_ns))| LiveRow {
            address,
            order,
            newest_ns,
        },
    ));
    live.sort_unstable_by_key(|row| (row.address, row.order));
    live.dedup_by(|later, kept| {
        let same = later.address == kept.address;
        if same {
            *kept = *later;
        }
        same
    });
    if live.len() > max_tracks {
        return Err(ERR_IDENTITY_BUDGET.into());
    }
    Ok(())
}

/// Forgets the ground transitions of aircraft that are not live.
fn prune_ground_to_live(ground: &mut BTreeMap<u32, GroundCausality>, live: &[LiveRow]) {
    ground.retain(|address, _| {
        live.binary_search_by_key(address, |row| row.address)
            .is_ok()
    });
}

fn output_row(o: &TrackOutput, i: usize) -> Result<OutRow, String> {
    Ok(OutRow {
        t_ns: required(&o.t_ns, i)?,
        addr: required(&o.addr, i)?,
        ident: required(&o.ident, i)?,
        ident_ns: required(&o.ident_ns, i)?,
        ident_conflict: required(&o.ident_conflict, i)?,
        lat_e7: required(&o.lat_e7, i)?,
        lon_e7: required(&o.lon_e7, i)?,
        vel_east_mps: required(&o.vel_east_mps, i)?,
        vel_north_mps: required(&o.vel_north_mps, i)?,
        pos_cov_m2: required(&o.pos_cov_m2, i)?,
        vel_cov_m2s2: required(&o.vel_cov_m2s2, i)?,
        turn_rate_rps: required(&o.turn_rate_rps, i)?,
        alt_ft: required(&o.alt_ft, i)?,
        alt_var_ft2: required(&o.alt_var_ft2, i)?,
        vrate_fpm: required(&o.vrate_fpm, i)?,
        vrate_var_fps2: required(&o.vrate_var_fps2, i)?,
        mu_h: required(&o.mu_h, i)?,
        mu_v: required(&o.mu_v, i)?,
        flags: required(&o.flags, i)?,
    })
}

fn append(o: &mut TrackOutput, r: OutRow) -> Result<(), String> {
    if o.t_ns.len() >= o.capacity {
        return Err(ERR_SNAPSHOT_CAPACITY.into());
    }
    o.t_ns.push(r.t_ns);
    o.addr.push(r.addr);
    o.ident.push(r.ident);
    o.ident_ns.push(r.ident_ns);
    o.ident_conflict.push(r.ident_conflict);
    o.lat_e7.push(r.lat_e7);
    o.lon_e7.push(r.lon_e7);
    o.vel_east_mps.push(r.vel_east_mps);
    o.vel_north_mps.push(r.vel_north_mps);
    o.pos_cov_m2.push(r.pos_cov_m2);
    o.vel_cov_m2s2.push(r.vel_cov_m2s2);
    o.turn_rate_rps.push(r.turn_rate_rps);
    o.alt_ft.push(r.alt_ft);
    o.alt_var_ft2.push(r.alt_var_ft2);
    o.vrate_fpm.push(r.vrate_fpm);
    o.vrate_var_fps2.push(r.vrate_var_fps2);
    o.mu_h.push(r.mu_h);
    o.mu_v.push(r.mu_v);
    o.flags.push(r.flags);
    Ok(())
}

fn fixed_i32(value: f64) -> Result<i32, String> {
    let rounded = oa_ieee::round(value);
    if !rounded.is_finite() || rounded < f64::from(i32::MIN + 1) || rounded > f64::from(i32::MAX) {
        return Err("unrepresentable tracker evidence value".into());
    }
    Ok(rounded as i32)
}

fn capture_ca_logs(s: &mut Surveillance) -> (Vec<oa_ca::Alert>, Vec<oa_ca::AltLost>) {
    let closed = s.alerts.items.clone();
    let altitude_lost = s.events.items.clone();
    alert_log_clear(&mut s.alerts);
    event_log_clear(&mut s.events);
    (closed, altitude_lost)
}

fn offline_projection_digest(
    time_ns: i64,
    tracks: &[ObservedTrack],
    alerts: &[oa_ca::Alert],
) -> Result<[u8; 32], String> {
    let mut hash = oa_sha256::Sha256::new();
    hash.update(&time_ns.to_le_bytes()).map_err(err)?;
    for track in tracks {
        hash.update(&track.state_ns.to_le_bytes()).map_err(err)?;
        hash.update(&track.newest_source_ns.to_le_bytes())
            .map_err(err)?;
        hash.update(&track.address.to_le_bytes()).map_err(err)?;
        hash.update(&track.lat_e7.to_le_bytes()).map_err(err)?;
        hash.update(&track.lon_e7.to_le_bytes()).map_err(err)?;
        hash.update(&track.altitude_ft.to_le_bytes()).map_err(err)?;
        hash.update(&track.vertical_rate_fpm.to_le_bytes())
            .map_err(err)?;
        hash.update(&track.east_mmps.to_le_bytes()).map_err(err)?;
        hash.update(&track.north_mmps.to_le_bytes()).map_err(err)?;
        hash.update(&track.r95_mm.to_le_bytes()).map_err(err)?;
    }
    for alert in alerts {
        hash.update(&alert.addr_a.to_le_bytes()).map_err(err)?;
        hash.update(&alert.addr_b.to_le_bytes()).map_err(err)?;
        hash.update(&alert.start_ns.to_le_bytes()).map_err(err)?;
        hash.update(&alert.end_ns.to_le_bytes()).map_err(err)?;
    }
    Ok(hash.finalize())
}

fn orientation(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> i8 {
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

fn between(value: i32, a: i32, b: i32) -> bool {
    value >= a.min(b) && value <= a.max(b)
}

fn on_segment(a: (i32, i32), b: (i32, i32), p: (i32, i32)) -> bool {
    between(p.0, a.0, b.0) && between(p.1, a.1, b.1)
}

fn segments_intersect(a: (i32, i32), b: (i32, i32), c: (i32, i32), d: (i32, i32)) -> bool {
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

fn scope_rect(projection: &oa_display::core::project::Projection) -> Option<(i32, i32, i32, i32)> {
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
fn on_scope((left, top, right, bottom): (i32, i32, i32, i32), (x, y): (i32, i32)) -> bool {
    (left..=right).contains(&x) && (top..=bottom).contains(&y)
}

fn segment_intersects_rect(a: (i32, i32), b: (i32, i32), rect: (i32, i32, i32, i32)) -> bool {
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

fn increment_ca_overlay(count: &mut u32) -> Result<(), String> {
    *count = count
        .checked_add(1)
        .ok_or_else(|| "CA overlay counter overflow".to_owned())?;
    Ok(())
}

/// What became of one active CA pair on the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaPairState {
    /// Connector and label drawn.
    Drawn,
    /// Both aircraft are located but the connector misses the scope.
    OffMap,
    /// An aircraft has no current position on the scope.
    NoPosition,
    /// Hidden by an explicit suppression or inhibition.
    Suppressed,
}

/// True when any doubt flag of a conflict-alert pair is set (see [`CA_DOUBT_FLAGS`]).
fn ca_doubt(flags: u16) -> bool {
    flags & CA_DOUBT_FLAGS != 0
}

/// True when any doubt flag of an MSAW alert is set (see [`MSAW_DOUBT_FLAGS`]).
fn msaw_doubt(flags: u16) -> bool {
    flags & MSAW_DOUBT_FLAGS != 0
}

/// Callsigns of the tracks by address, as far as they are current evidence: one row per address,
/// ascending, so a frame refills the same buffer and a lookup is a binary search.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CaNames {
    rows: Vec<(u32, [u8; 8])>,
}

impl CaNames {
    fn new() -> Self {
        Self::default()
    }

    /// Sets the callsign of `address`, replacing an earlier one as a map insert does.
    fn insert(&mut self, address: u32, callsign: [u8; 8]) {
        match self.rows.last() {
            Some(&(last, _)) if last >= address => {}
            _ => {
                self.rows.push((address, callsign));
                return;
            }
        }
        match self.rows.binary_search_by_key(&address, |row| row.0) {
            Ok(at) => {
                if let Some(row) = self.rows.get_mut(at) {
                    row.1 = callsign;
                }
            }
            Err(at) => self.rows.insert(at, (address, callsign)),
        }
    }

    fn get(&self, address: &u32) -> Option<&[u8; 8]> {
        let at = self.rows.binary_search_by_key(address, |row| row.0).ok()?;
        self.rows.get(at).map(|row| &row.1)
    }
}

/// The identity of an aircraft in a CA label or list row: its callsign, else its address in hex.
fn ca_identity(names: &CaNames, address: u32) -> String {
    let callsign = names.get(&address).copied().unwrap_or([0; 8]);
    let label = oa_display::core::alert_markers::identity_label(&callsign, address);
    oa_display::core::text::text_str(&label).to_owned()
}

/// The segment `a` to `b` cut where it crosses the pixel row `floor` (in sixteenths), keeping the
/// part at or under it. A segment wholly under it, or wholly above it, is returned as it is.
fn clip_below(a: (i32, i32), b: (i32, i32), floor: i32) -> ((i32, i32), (i32, i32)) {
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
fn push_ca_connector(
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

#[cfg(test)]
fn render_ca_overlay(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    alerts: &[oa_ca::Alert],
    tracks: &[ObservedTrack],
    states: &mut Vec<CaPairState>,
) -> Result<CaOverlayStats, String> {
    render_ca_overlay_with(list, projection, alerts, tracks, states, &TEXT_SIZES_TODAY)
}

/// [`render_ca_overlay`] with the `CA` label drawn at `sizes.pair_label`.
fn render_ca_overlay_with(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    alerts: &[oa_ca::Alert],
    tracks: &[ObservedTrack],
    states: &mut Vec<CaPairState>,
    sizes: &TextSizes,
) -> Result<CaOverlayStats, String> {
    let mut stats = CaOverlayStats {
        pairs_examined: u32::try_from(alerts.len()).map_err(|_| "CA alert count overflow")?,
        ..CaOverlayStats::default()
    };
    if alerts.is_empty() {
        return Ok(stats);
    }
    let rect = scope_rect(projection).ok_or("invalid scope bounds for CA overlay")?;
    let mut dashed_connectors = 0usize;
    let mut positions = Vec::with_capacity(tracks.len());
    for track in tracks {
        positions.push((
            track.address,
            oa_display::core::project::project(projection, track.lat_e7, track.lon_e7),
        ));
    }
    positions.sort_unstable_by_key(|(address, _)| *address);
    for alert in alerts {
        let locate = |address| {
            positions
                .binary_search_by_key(&address, |(key, _)| *key)
                .ok()
                .and_then(|index| positions.get(index))
                .and_then(|(_, point)| *point)
        };
        let (Some(point_a), Some(point_b)) = (locate(alert.addr_a), locate(alert.addr_b)) else {
            increment_ca_overlay(&mut stats.pairs_unlocated)?;
            states.push(CaPairState::NoPosition);
            continue;
        };
        if !segment_intersects_rect(point_a, point_b, rect) {
            increment_ca_overlay(&mut stats.pairs_offscreen)?;
            states.push(CaPairState::OffMap);
            continue;
        }
        let dashed = ca_doubt(alert.flags) && dashed_connectors < CA_DASHED_CONNECTORS;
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
            "CA",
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

/// What the CA list drew: every active pair is counted in `total`; `not_listed` of them did not
/// fit the rows and are said so in the heading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CaListStats {
    total: u32,
    not_listed: u32,
}

/// One row of the CA list: `<A>/<B>`, a `?` when any doubt flag of the alert is set, and why the
/// pair cannot be seen on the scope, if it cannot.
fn ca_list_row(alert: &oa_ca::Alert, state: CaPairState, names: &CaNames) -> String {
    let tag = match state {
        CaPairState::Drawn => "",
        CaPairState::OffMap => " OFF MAP",
        CaPairState::NoPosition => " NO POSITION",
        CaPairState::Suppressed => " SUPPRESSED",
    };
    format!(
        "{}/{}{}{tag}",
        ca_identity(names, alert.addr_a),
        ca_identity(names, alert.addr_b),
        if ca_doubt(alert.flags) { "?" } else { "" }
    )
}

/// The CA list: a heading `CA <n>` (n the total active pairs, drawn or not) and one row for each
/// pair, at the top right of the scope below the status band. Pairs that cannot be seen (not
/// drawn, off the map, without a position, suppressed) are listed before the drawn ones, so when
/// the rows run out the heading says `CA <n> (+<k> NOT LISTED)` and the drawn pairs, which show
/// on the scope, are the ones left off. When `doubt_solid` doubted connectors were drawn solid
/// because of the dash cap, the row under the heading says `CA DOUBT NOT DASHED <n>`. Nothing is
/// drawn for no pairs.
#[cfg(test)]
fn render_ca_list(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    pairs: &[(oa_ca::Alert, CaPairState)],
    names: &CaNames,
    doubt_solid: u32,
) -> Result<CaListStats, String> {
    render_ca_list_with(
        list,
        projection,
        pairs,
        names,
        doubt_solid,
        &TEXT_SIZES_TODAY,
    )
}

/// [`render_ca_list`] with the rows at `sizes.alert_list` on the pitch that follows it.
fn render_ca_list_with(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    pairs: &[(oa_ca::Alert, CaPairState)],
    names: &CaNames,
    doubt_solid: u32,
    sizes: &TextSizes,
) -> Result<CaListStats, String> {
    let pitch = alert_list_pitch(sizes.alert_list)?;
    let total = u32::try_from(pairs.len()).map_err(|_| "CA list pair count overflow")?;
    if pairs.is_empty() {
        return Ok(CaListStats::default());
    }
    let mut order: Vec<&(oa_ca::Alert, CaPairState)> = pairs.iter().collect();
    // Stable: pairs that cannot be drawn first, each group in alert order.
    order.sort_by_key(|(_, state)| matches!(state, CaPairState::Drawn));
    let listed = order.len().min(CA_LIST_ROWS);
    let not_listed = u32::try_from(order.len() - listed).map_err(|_| "CA list overflow")?;
    let heading = if not_listed == 0 {
        format!("CA {total}")
    } else {
        format!("CA {total} (+{not_listed} NOT LISTED)")
    };
    let x = (i32::try_from(projection.width).map_err(|_| "scope width")? - CA_LIST_MARGIN_PX) * 16;
    let top = alert_list_band_top(projection, sizes)? + CA_LIST_MARGIN_PX;
    let note = (doubt_solid > 0).then(|| format!("CA DOUBT NOT DASHED {doubt_solid}"));
    let texts = std::iter::once(heading).chain(note).chain(
        order
            .iter()
            .take(listed)
            .map(|(alert, state)| ca_list_row(alert, *state, names)),
    );
    for (row, text) in texts.enumerate() {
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
    Ok(CaListStats { total, not_listed })
}

pub fn surveillance_finish(
    s: &mut Surveillance,
    ownership: Option<&OwnershipStatus>,
) -> Result<SurveillanceFrame, String> {
    surveillance_finish_with_visibility(s, ownership, true, None)
}

pub(crate) fn surveillance_finish_with_visibility(
    s: &mut Surveillance,
    ownership: Option<&OwnershipStatus>,
    include_surveillance: bool,
    unavailable_reason: Option<ProductUnavailableReason>,
) -> Result<SurveillanceFrame, String> {
    surveillance_finish_with_policy(
        s,
        ownership,
        include_surveillance,
        unavailable_reason,
        None,
        SECOND_NS,
        None,
    )
}

type TrafficPolicySelector<'a> = dyn FnMut(
        &ObservedTrack,
        Option<TrackCallsignEvidence>,
    ) -> Result<oa_display::core::traffic::TrafficBlockPolicy, String>
    + 'a;

#[cfg(test)]
pub(crate) fn surveillance_finish_with_traffic_policy_and_track_period(
    s: &mut Surveillance,
    ownership: Option<&OwnershipStatus>,
    include_surveillance: bool,
    unavailable_reason: Option<ProductUnavailableReason>,
    policy_for_track: &mut TrafficPolicySelector<'_>,
    track_health_period_ns: i64,
) -> Result<SurveillanceFrame, String> {
    surveillance_finish_with_policy(
        s,
        ownership,
        include_surveillance,
        unavailable_reason,
        Some(policy_for_track),
        track_health_period_ns,
        None,
    )
}

/// As [`surveillance_finish_with_traffic_policy_and_track_period`], with the route conformance's
/// source of flights and routes. With the feature off (`route_source` or the setup absent) this
/// is the same frame.
pub(crate) fn surveillance_finish_with_route_conform(
    s: &mut Surveillance,
    ownership: Option<&OwnershipStatus>,
    include_surveillance: bool,
    unavailable_reason: Option<ProductUnavailableReason>,
    policy_for_track: &mut TrafficPolicySelector<'_>,
    track_health_period_ns: i64,
    route_source: Option<&mut dyn crate::route_conform::RouteSource>,
) -> Result<SurveillanceFrame, String> {
    surveillance_finish_with_policy(
        s,
        ownership,
        include_surveillance,
        unavailable_reason,
        Some(policy_for_track),
        track_health_period_ns,
        route_source,
    )
}

/// Turns the route conformance on for this session (OA-FLT-062): the setup is checked against the
/// profile's track capacity and everything it uses is reserved here. Refused, with the reason, when
/// the setup is refused or the feature is already on.
pub(crate) fn surveillance_enable_route_conform(
    s: &mut Surveillance,
    setup: crate::route_conform::RouteConformSetup,
) -> Result<(), String> {
    if s.route_conform.is_some() {
        return Err("route conformance is already on".into());
    }
    let route = crate::route_conform::RouteConform::new(setup, s.profile.max_tracks)
        .map_err(|refusal| refusal.text())?;
    s.route_conform = Some(Box::new(route));
    Ok(())
}

/// Whether the route conformance is on.
pub(crate) fn route_conform_enabled(s: &Surveillance) -> bool {
    s.route_conform.is_some()
}

/// What the route conformance did on the newest cutoff, `None` when it is off.
pub(crate) fn route_conform_last(s: &Surveillance) -> Option<crate::route_conform::CutoffWork> {
    s.route_conform.as_ref().map(|route| route.last())
}

/// The tracks that hold an altitude-conformance memory, which is the set the level bust alert
/// judges: a track has one only when its flight has an assigned or interim altitude.
pub(crate) fn alt_conform_tracks(s: &Surveillance) -> usize {
    s.alt_conform.len()
}

fn prepare_current_frame_rows(
    s: &mut Surveillance,
    time_ns: i64,
) -> Result<PreparedFrameRows, String> {
    // The mark is left whether the rows were built or not: a frame that cannot be built no longer
    // ends the session (OA-DSP-146).
    let rows_mark = stage_clock::enter(Stage::PrepareRows);
    let rows = build_current_frame_rows(s, time_ns);
    stage_clock::leave(rows_mark);
    rows
}

fn build_current_frame_rows(
    s: &mut Surveillance,
    time_ns: i64,
) -> Result<PreparedFrameRows, String> {
    let advance_mark = stage_clock::enter(Stage::TrackerAdvance);
    match s.fusion.as_mut() {
        Some(radar) => radar.advance(time_ns, &mut s.drain),
        None => tracker_advance(&mut s.tracker, time_ns, &mut s.drain),
    }
    stage_clock::leave(advance_mark);
    if let Some(radar) = s.fusion.as_mut() {
        // What the fusion applied in this advance and left in no counted disposition is judged by
        // the raw picture's one rule, in the next frame (OA-DSP-146).
        let step = radar.ledger_step();
        s.raw.note_fused_frame(&step);
    }
    if s.fusion.is_some() {
        key_rename::apply_key_renames(s, time_ns);
        note_radar_altitude_evidence(s);
    }
    if let Some(before) = s.outage_tracks.take() {
        let dropped = before
            .iter()
            .filter(|address| !tracker_live_iter(s.trk()).any(|(live, _)| live == **address))
            .count();
        s.tracks_dropped_in_outage = s
            .tracks_dropped_in_outage
            .saturating_add(u64::try_from(dropped).map_err(|_| ERR_DROPPED_COUNT)?);
    }
    let frame_output = &s.drain;
    if s.raw.injects_build_failure() {
        return Err(DRILL_BUILD_ERROR.into());
    }
    #[cfg(test)]
    if let Some(text) = s.test_prepare_error {
        return Err(text.into());
    }
    if s.drain.overflow != 0
        || s.drain.t_ns.len() > s.profile.max_drain_rows
        || frame_output.overflow != 0
    {
        return Err(ERR_LOST_WORK.into());
    }
    let mut scratch = s
        .frame_scratch
        .take()
        .unwrap_or_else(|| FrameScratch::new(s.profile.max_tracks));
    scratch.clear();
    let mut index = s
        .frame_index
        .take()
        .unwrap_or_else(|| FrameIndex::new(s.profile.max_tracks));
    index.clear();
    #[cfg(test)]
    let hidden = |address: u32| s.test_hidden_rows.contains(&address);
    #[cfg(not(test))]
    let hidden = |_address: u32| false;
    let built = index_current_rows(
        &mut index.latest,
        frame_output,
        time_ns,
        s.profile.max_tracks,
        hidden,
    )
    .and_then(|replaced| {
        index_live_tracks(
            &mut index.live,
            tracker_live_iter(s.trk()),
            s.profile.max_tracks,
        )
        .map(|()| replaced)
    });
    let duplicate_rows_replaced = match built {
        Ok(replaced) => replaced,
        Err(error) => {
            // The buffers go back for the frame that stands in for this one.
            s.frame_scratch = Some(scratch);
            s.frame_index = Some(index);
            return Err(error);
        }
    };
    prune_ground_to_live(&mut s.ground_transitions, &index.live);
    prune_baro_evidence(&mut s.baro_seen, time_ns);
    prune_fast_rates(&mut s.fast_rates, time_ns);
    // Only rows stamped at the frame time reach the nets: a live confirmed track with none is
    // counted, never silently absent.
    let FrameScratch {
        snapshot,
        ca_rows,
        msaw_rows,
        mut live_without_row,
        mut live_now,
    } = scratch;
    for row in &index.live {
        live_now.push(row.address);
        if index
            .latest
            .binary_search_by_key(&row.address, |&(address, _)| address)
            .is_err()
        {
            live_without_row.push(row.address);
        }
    }
    let mut prepared = PreparedFrameRows {
        live_without_row,
        live_now,
        snapshot,
        ca_rows,
        tracks: Vec::with_capacity(index.latest.len()),
        flags: Vec::with_capacity(index.latest.len()),
        msaw_rows,
        msaw_altitude_source_unknown: 0,
        ca_rate_unknown_rows: 0,
        ca_rate_unknown_causes: [0; RATE_CAUSES],
        ca_rate_outcomes: [0; RATE_OUTCOMES],
        msaw_rate_unknown_rows: 0,
        duplicate_rows_replaced,
    };
    for &(address, row_index) in &index.latest {
        if let Err(error) = append_current_track_row(
            s,
            time_ns,
            frame_output,
            &index.live,
            address,
            row_index,
            &mut prepared,
        ) {
            let PreparedFrameRows {
                snapshot,
                ca_rows,
                msaw_rows,
                live_without_row,
                live_now,
                ..
            } = prepared;
            s.frame_scratch = Some(FrameScratch {
                snapshot,
                ca_rows,
                msaw_rows,
                live_without_row,
                live_now,
            });
            s.frame_index = Some(index);
            return Err(error);
        }
    }
    s.frame_index = Some(index);
    settle_first_reports(s, time_ns, &prepared.live_now);
    Ok(prepared)
}

/// The text of the drill's unbuildable output.
const DRILL_BUILD_ERROR: &str = "tracker output cannot be built (drill)";
// The texts of the failures of room, one const each so the place that raises one and the list of the
// ones that recover cannot drift apart.
const ERR_LOST_WORK: &str = "tracker output lost work";
const ERR_TRACK_CAPACITY: &str = "current track capacity exhausted";
const ERR_SNAPSHOT_CAPACITY: &str = "current tracker snapshot capacity exhausted";
const ERR_DROPPED_COUNT: &str = "dropped track count overflow";
const ERR_IDENTITY_BUDGET: &str = "tracker live identity budget exceeded";
/// The failures of room that step down to the raw picture instead of ending the session.
pub(crate) const RECOVERABLE_BUILD_ERRORS: [&str; 6] = [
    ERR_LOST_WORK,
    ERR_TRACK_CAPACITY,
    ERR_SNAPSHOT_CAPACITY,
    ERR_DROPPED_COUNT,
    ERR_IDENTITY_BUDGET,
    DRILL_BUILD_ERROR,
];

/// Whether a failure to build the frame's output is a capacity or overflow failure, which the
/// session survives as the raw picture (OA-DSP-146), and the fixed text the log keeps for it. Every
/// other failure (a row with no live track, evidence from the future, an invalid radius, a missing
/// column) is a broken invariant and ends the session as before.
fn recoverable_build_error(error: &str) -> Option<&'static str> {
    RECOVERABLE_BUILD_ERRORS
        .into_iter()
        .find(|text| error == *text)
}

/// The frame's rows when the tracker's output could not be built: none, with the live tracks
/// counted as having no row. Built from the live tracks alone, in the frame's own buffers, so it
/// allocates nothing per frame and builds nothing the failed step could fail on again.
fn unbuilt_rows(s: &mut Surveillance) -> PreparedFrameRows {
    let mut scratch = s
        .frame_scratch
        .take()
        .unwrap_or_else(|| FrameScratch::new(s.profile.max_tracks));
    scratch.clear();
    let FrameScratch {
        snapshot,
        ca_rows,
        msaw_rows,
        mut live_without_row,
        mut live_now,
    } = scratch;
    live_now.extend(tracker_live_iter(s.trk()).map(|(address, _)| address));
    live_now.sort_unstable();
    live_now.dedup();
    live_without_row.extend_from_slice(&live_now);
    PreparedFrameRows {
        snapshot,
        ca_rows,
        tracks: Vec::new(),
        flags: Vec::new(),
        msaw_rows,
        msaw_altitude_source_unknown: 0,
        ca_rate_unknown_rows: 0,
        ca_rate_unknown_causes: [0; RATE_CAUSES],
        ca_rate_outcomes: [0; RATE_OUTCOMES],
        msaw_rate_unknown_rows: 0,
        duplicate_rows_replaced: 0,
        live_without_row,
        live_now,
    }
}

fn append_current_track_row(
    s: &Surveillance,
    time_ns: i64,
    frame_output: &TrackOutput,
    live: &[LiveRow],
    address: u32,
    index: usize,
    prepared: &mut PreparedFrameRows,
) -> Result<(), String> {
    let row = output_row(frame_output, index)?;
    let source_ns = live
        .binary_search_by_key(&address, |row| row.address)
        .ok()
        .and_then(|at| live.get(at))
        .ok_or("emitted row has no live track")?
        .newest_ns;
    if source_ns > time_ns {
        return Err("tracker snapshot contains future source evidence".into());
    }
    let radius = r95_m_of(&row.pos_cov_m2);
    let radius_mm = oa_ieee::round(radius * 1000.0);
    if !radius_mm.is_finite() || radius_mm < 0.0 || radius_mm > f64::from(u32::MAX) {
        return Err("invalid tracker radius".into());
    }
    let altitude = if row.flags & O_HAS_ALT != 0 {
        fixed_i32(f64::from(row.alt_ft))?
    } else {
        NONE_I32
    };
    let rate = if row.flags & O_HAS_ALT != 0 {
        fixed_i32(f64::from(row.vrate_fpm))?
    } else {
        NONE_I32
    };
    prepared.tracks.push(ObservedTrack {
        state_ns: time_ns,
        newest_source_ns: source_ns,
        address,
        lat_e7: row.lat_e7,
        lon_e7: row.lon_e7,
        altitude_ft: altitude,
        vertical_rate_fpm: rate,
        east_mmps: fixed_i32(f64::from(row.vel_east_mps) * 1000.0)?,
        north_mmps: fixed_i32(f64::from(row.vel_north_mps) * 1000.0)?,
        r95_mm: radius_mm as u32,
    });
    prepared.flags.push(row.flags);
    let mut ca_flags = 0;
    if coasting_by_report_age(s, address, time_ns, row.flags) {
        ca_flags |= F_COAST;
    }
    if row.flags & O_UNCERTAIN != 0 {
        ca_flags |= F_UNCERTAIN;
    }
    if row.flags & O_IDENTITY_UNCONFIRMED != 0 {
        ca_flags |= F_IDENTITY_UNCONFIRMED;
    }
    // An aircraft whose own report gave a rate beyond the default bound is not trusted to hold the
    // rate the tracker kept (OA-CA-064): the tracker may have discarded that report as
    // contradicting its altitude, and the rate is then unknown to the alert, with the wider bound.
    let own_bound = own_rate_bound_fpm(s, address, time_ns);
    // The altitude of a track of known rate ages too (OA-CA-064): the track carries the drift of
    // its rate, for CA to age the altitude by.
    let alt_age_ds = altitude_age_ds(s, address, time_ns);
    let ca_rate = if own_bound == 0 {
        known_vrate_fpm(&row)
    } else {
        f32::NAN
    };
    let known_drift = if ca_rate.is_nan() {
        0
    } else {
        known_rate_drift_fpm(row.vrate_var_fps2)
    };
    if ca_rate.is_nan() {
        prepared.ca_rate_unknown_rows = prepared.ca_rate_unknown_rows.saturating_add(1);
        let cause = rate_cause(
            s,
            address,
            time_ns,
            row.flags & O_HAS_ALT != 0,
            own_bound != 0,
        );
        if let Some(n) = prepared.ca_rate_unknown_causes.get_mut(cause) {
            *n = n.saturating_add(1);
        }
    }
    let (reported, outcome) = if ca_rate.is_nan() && own_bound == 0 {
        reported_rate_outcome(s, address, time_ns)
    } else {
        ((oa_ca::NO_REPORT_RATE, 0), 5)
    };
    if ca_rate.is_nan() {
        if let Some(n) = prepared.ca_rate_outcomes.get_mut(outcome) {
            *n = n.saturating_add(1);
        }
    }
    prepared.ca_rows.push(CaTrack {
        lat_deg: f64::from(row.lat_e7) / 1e7,
        lon_deg: f64::from(row.lon_e7) / 1e7,
        addr: address,
        vel_east_mps: row.vel_east_mps,
        vel_north_mps: row.vel_north_mps,
        r95_m: radius as f32,
        alt_ft: if row.flags & O_HAS_ALT != 0 {
            row.alt_ft
        } else {
            f32::NAN
        },
        vrate_fpm: ca_rate,
        flags: ca_flags,
        ground: ground_state_for_track(&s.ground_transitions, address, time_ns),
        alt_age_ds,
        bound_fpm: if !ca_rate.is_nan() {
            known_drift
        } else if reported.0 == oa_ca::NO_REPORT_RATE {
            own_bound
        } else {
            reported.1
        },
        report_rate_q4: reported.0,
    });
    if TRACE_ON.load(core::sync::atomic::Ordering::Relaxed) {
        if let Some(ca) = prepared.ca_rows.last() {
            trace_note(time_ns, ca, outcome);
        }
    }
    if s.msaw.is_some() {
        append_msaw_track(s, time_ns, address, row, radius, prepared)?;
    }
    append(&mut prepared.snapshot, row)
}

/// The causes a conflict-alert row can have an unknown rate for, as [`rate_cause`] counts them:
/// altitude (none, yes) by evidence (none, newest report without a rate, newest report with one) by
/// age of the newest report (up to 1 s, 5 s, 21 s, older), and one for a row widened on a fast
/// reported rate.
pub const RATE_CAUSES: usize = 2 * 3 * 4 + 1;

/// The cause of an unknown rate of the row of `address` at `time_ns` (index into [`RATE_CAUSES`]).
fn rate_cause(s: &Surveillance, address: u32, time_ns: i64, has_alt: bool, widened: bool) -> usize {
    if widened {
        return RATE_CAUSES - 1;
    }
    let (evidence, age) = match s.baro_seen.get(&address) {
        None => (0, 0),
        Some(known) => {
            let with_rate = known.own.reported_fpm_within(time_ns, i64::MAX).is_some();
            let age_ns = time_ns.saturating_sub(known.source_ns());
            let bucket = if age_ns <= 1_000_000_000 {
                0
            } else if age_ns <= 5_000_000_000 {
                1
            } else if age_ns <= 21_000_000_000 {
                2
            } else {
                3
            };
            (1 + usize::from(with_rate), bucket)
        }
    };
    usize::from(has_alt) * 12 + evidence * 4 + age
}

/// The words for a cause index of [`rate_cause`].
pub fn rate_cause_name(cause: usize) -> String {
    if cause == RATE_CAUSES - 1 {
        return "widened on a fast reported rate".into();
    }
    let pick = |names: &[&'static str], at: usize| names.get(at).copied().unwrap_or("");
    let alt = pick(&["no altitude", "altitude"], cause / 12 % 2);
    let evidence = pick(
        &[
            "no evidence kept",
            "newest report without a rate",
            "newest report with a rate",
        ],
        cause % 12 / 4 % 3,
    );
    let age = pick(
        &["up to 1 s old", "1 to 5 s", "5 to 21 s", "over 21 s"],
        cause % 4,
    );
    format!("{alt}, {evidence}, {age}")
}

/// The vertical rate a safety consumer may rely on, feet per minute, or NaN when the row has no
/// altitude or the rate's standard deviation exceeds [`RATE_KNOWN_MAX_STD_FPS`]. Consumers read
/// NaN as an unknown rate and assume the conservative case.
/// The least drift of a known rate, feet per minute (OA-CA-065, ours).
const KNOWN_RATE_DRIFT_FLOOR_FPM: f64 = 500.0;

/// How far a known rate may be from what the age of the altitude has moved it, feet per minute:
/// the larger of three standard deviations of the rate and [`KNOWN_RATE_DRIFT_FLOOR_FPM`], held in
/// the field of [`CaTrack::bound_fpm`] (OA-CA-065).
fn known_rate_drift_fpm(vrate_var_fps2: f32) -> u16 {
    let three_sigma = 3.0 * f64::from(vrate_var_fps2).sqrt() * 60.0;
    let drift = three_sigma.max(KNOWN_RATE_DRIFT_FLOOR_FPM).ceil();
    if drift.is_finite() && drift < f64::from(u16::MAX) {
        drift as u16
    } else {
        u16::MAX
    }
}

fn known_vrate_fpm(row: &OutRow) -> f32 {
    let std_fps = f64::from(row.vrate_var_fps2).sqrt();
    if row.flags & O_HAS_ALT != 0 && std_fps <= RATE_KNOWN_MAX_STD_FPS {
        row.vrate_fpm
    } else {
        f32::NAN
    }
}

/// The vertical rate MSAW predicts a track on, with [`oa_msaw::F_RATE_UNKNOWN`] when the tracker
/// does not know its rate (OA-MSAW-018). NaN, unflagged, when the row has no altitude.
fn msaw_vrate(row: &OutRow, own_fpm: Option<i32>) -> (f32, u16) {
    if row.flags & O_HAS_ALT == 0 {
        return (f32::NAN, 0);
    }
    let std_fps = f64::from(row.vrate_var_fps2).sqrt();
    let known = std_fps <= RATE_KNOWN_MAX_STD_FPS;
    let rate = oa_msaw::conservative_vrate_fpm(f64::from(row.vrate_fpm), std_fps, known, own_fpm);
    (rate, if known { 0 } else { oa_msaw::F_RATE_UNKNOWN })
}

/// Whether the safety nets treat the track as coasting at `time_ns`: its row says so, or its
/// last report is older than the configured number of the configured expected intervals (3 of 1 s
/// live). The feed's own expected interval (OA-TRK-012, row w2-62) changes only the label the
/// scope and the counts use (`O_COAST`); the widening of the conflict alert and of the terrain
/// warning for a track between reports stays what it was without it, from the age of the report.
fn coasting_by_report_age(s: &Surveillance, address: u32, time_ns: i64, flags: u16) -> bool {
    if flags & O_COAST != 0 {
        return true;
    }
    let cfg = tracker_config(&s.tracker);
    let limit = cfg
        .coast_after_intervals
        .saturating_mul(cfg.expected_interval_ns);
    tracker_last_update_ns(&s.tracker, address)
        .and_then(|last| time_ns.checked_sub(last))
        .is_some_and(|age| age > limit)
}

fn append_msaw_track(
    s: &Surveillance,
    time_ns: i64,
    address: u32,
    row: OutRow,
    radius: f64,
    prepared: &mut PreparedFrameRows,
) -> Result<(), String> {
    let mut msaw_flags = 0;
    if coasting_by_report_age(s, address, time_ns, row.flags) {
        msaw_flags |= oa_msaw::F_COAST;
    }
    if row.flags & O_UNCERTAIN != 0 {
        msaw_flags |= oa_msaw::F_UNCERTAIN;
    }
    if row.flags & O_IDENTITY_UNCONFIRMED != 0 {
        msaw_flags |= oa_msaw::F_IDENTITY_UNCONFIRMED;
    }
    let evidence = s.baro_seen.get(&address).copied();
    let age_s = match evidence {
        Some(known) if known.source_ns() <= time_ns => {
            let age = time_ns
                .checked_sub(known.source_ns())
                .ok_or("barometric source age overflow")?;
            let exact = age as f64 / 1e9;
            let rounded = exact as f32;
            if f64::from(rounded) < exact {
                f32::from_bits(
                    rounded
                        .to_bits()
                        .checked_add(1)
                        .ok_or("altitude age rounding overflow")?,
                )
            } else {
                rounded
            }
        }
        Some(_) => return Err("barometric evidence is after the state cutoff".into()),
        None => {
            prepared.msaw_altitude_source_unknown =
                prepared.msaw_altitude_source_unknown.saturating_add(1);
            f32::NAN
        }
    };
    let (msaw_rate, rate_flag) =
        msaw_vrate(&row, evidence.and_then(|e| e.own.rate_fpm_at(time_ns)));
    if rate_flag != 0 || msaw_rate.is_nan() {
        prepared.msaw_rate_unknown_rows = prepared.msaw_rate_unknown_rows.saturating_add(1);
    }
    prepared.msaw_rows.push(oa_msaw::MsawTrack {
        lat_deg: f64::from(row.lat_e7) / 1e7,
        lon_deg: f64::from(row.lon_e7) / 1e7,
        addr: address,
        vel_east_mps: row.vel_east_mps,
        vel_north_mps: row.vel_north_mps,
        r95_m: radius as f32,
        alt_ft: match evidence {
            Some(known) if row.flags & O_HAS_ALT != 0 => {
                msaw_input_altitude_ft(row.alt_ft, known.alt_ft())
            }
            _ => f32::NAN,
        },
        vrate_fpm: msaw_rate,
        flags: msaw_flags | rate_flag,
        ground: ground_state_for_msaw(&s.ground_transitions, address, time_ns),
        alt_age_s: age_s,
        alt_change_10s_ft: f32::NAN,
        ground_ft: f32::NAN,
    });
    Ok(())
}

/// The altitude conformance of every track that has an assigned or interim altitude, run once for
/// each track update, and the `ALT` mark of each one in `Deviation`. `policies` and `tracks` are
/// both strictly increasing by address. A track that has left the list takes its memory with it; a
/// track with no reference holds none.
fn altitude_deviation_marks(
    s: &mut Surveillance,
    tracks: &[ObservedTrack],
    policies: &[oa_display::core::traffic::TrafficBlockPolicy],
) -> Vec<BlockAlertMark> {
    s.alt_conform
        .retain(|address, _| tracks.binary_search_by_key(address, |t| t.address).is_ok());
    let mut marks = Vec::new();
    for policy in policies {
        let Ok(index) = tracks.binary_search_by_key(&policy.address, |t| t.address) else {
            continue;
        };
        let Some(track) = tracks.get(index) else {
            continue;
        };
        if policy.assigned_ft.is_none() && policy.interim_ft.is_none() {
            s.alt_conform.remove(&policy.address);
            continue;
        }
        if !s.alt_conform.contains_key(&policy.address)
            && s.alt_conform.len() >= s.profile.max_tracks
        {
            continue;
        }
        let slot = s.alt_conform.entry(policy.address).or_default();
        // A slot with no update folded yet has `source_ns` 0 and no memory: the first update
        // folds whatever its time, and a later frame with the same update only repeats the alert.
        let first = slot.mem == AltConformMem::default();
        if first || slot.source_ns != track.newest_source_ns {
            let alt = (track.altitude_ft != NONE_I32).then_some(track.altitude_ft);
            // The level rule counts time from the update's own measurement time.
            slot.alert = altitude_conform(
                &mut slot.mem,
                track.newest_source_ns,
                alt,
                policy.assigned_ft,
                policy.interim_ft,
            )
            .is_alert();
            slot.source_ns = track.newest_source_ns;
        }
        if slot.alert {
            marks.push(BlockAlertMark {
                address: policy.address,
                conflict: AlertState::None,
                terrain: AlertState::None,
                // The decision has no acknowledge input: the tag is solid.
                altitude: AlertState::Acknowledged,
                route: AlertState::None,
            });
        }
    }
    // The aircraft the strip names, longest raised first and then by address, whether or not a
    // block is drawn for them.
    let alerting: Vec<u32> = marks.iter().map(|mark| mark.address).collect();
    s.alt_raised.retain(|address, _| alerting.contains(address));
    for address in &alerting {
        s.alt_raised.entry(*address).or_insert(s.frames as u64);
    }
    let mut order: Vec<(u64, u32)> = s.alt_raised.iter().map(|(a, f)| (*f, *a)).collect();
    order.sort_unstable();
    s.notice_alt = order
        .iter()
        .map(|&(_, address)| crate::route_conform::ident_of(policies, address))
        .collect();
    marks
}

/// The `RTE` mark of each track with a route conformance alert (OA-DSP-126), and the strip lines
/// of the cutoff. Nothing when the feature is off. Without flight policies or a source of routes
/// there is nothing to judge against: the memory is dropped and no mark is made.
fn route_deviation_marks(
    s: &mut Surveillance,
    tracks: &[ObservedTrack],
    policies: Option<&[oa_display::core::traffic::TrafficBlockPolicy]>,
    source: Option<&mut (dyn crate::route_conform::RouteSource + '_)>,
) -> Vec<BlockAlertMark> {
    let Some(route) = s.route_conform.as_deref_mut() else {
        return Vec::new();
    };
    match (policies, source) {
        (Some(policies), Some(source)) => {
            let marks = route.run(tracks, policies, source);
            s.notice_route = Some(route.status().clone());
            marks
        }
        _ => {
            route.clear();
            Vec::new()
        }
    }
}

/// A suppression whose alert is gone with it: a track lost or the pair parted. Ended here, with
/// the reason, rather than left to run to its end unseen.
fn end_pairs_without_alert(s: &mut Surveillance, tracks: &[ObservedTrack], time_ns: i64) {
    let lost = crate::alert_control::end_pairs_without_alert(
        &mut s.inhibits,
        ca_open(&s.ca),
        |address| tracks.iter().any(|t| t.address == address),
        time_ns,
    );
    if !lost.is_empty() {
        crate::alert_control::housekeeping_ended(
            &mut s.inhibits,
            &mut s.ended_controls,
            time_ns,
            &lost,
        );
    }
}

/// The terrain-warning cycle of one frame, bracketed as the MSAW stage; `None` without the service.
fn msaw_stage(
    s: &mut Surveillance,
    time_ns: i64,
    rows: &[oa_msaw::MsawTrack],
) -> Option<Result<crate::msaw_bridge::RegionalMsawFrame, String>> {
    let service = s.msaw.as_mut()?;
    let mark = stage_clock::enter(Stage::Msaw);
    let cycle = crate::msaw_bridge::regional_msaw_cycle(
        service,
        time_ns,
        rows,
        &mut s.states,
        &mut s.inhibits,
    );
    stage_clock::leave(mark);
    Some(cycle)
}

/// What the nets do while the scope is the raw picture: nothing runs, each reports `Unavailable`
/// in the state table (OA-DSP-146).
fn raw_picture_nets(s: &mut Surveillance, time_ns: i64) -> Result<oa_ca::CycleOut, String> {
    let report = NetReport::Unavailable {
        reason: Reason::Maintenance,
    };
    for net in std::iter::once(NetId::ConflictAlert).chain(s.msaw.is_some().then_some(NetId::Msaw))
    {
        state_report(&mut s.states, net, report, time_ns, time_ns)
            .map_err(|e| format!("tracking-failed net report refused: {e:?}"))?;
    }
    Ok(oa_ca::CycleOut {
        stats: oa_ca::CycleStats::default(),
        report,
        work_short: 0,
        input_short: 0,
    })
}

/// The nets that read tracks, run for one frame.
fn track_nets(
    s: &mut Surveillance,
    time_ns: i64,
    ca_rows: &[CaTrack],
    msaw_rows: &[oa_msaw::MsawTrack],
    tracks: &[ObservedTrack],
) -> Result<
    (
        Option<crate::msaw_bridge::RegionalMsawFrame>,
        oa_ca::CycleOut,
    ),
    String,
> {
    let msaw = msaw_stage(s, time_ns, msaw_rows);
    let msaw = msaw.transpose()?;
    let ca_mark = stage_clock::enter(Stage::ConflictAlert);
    let ca = ca_cycle_with_inhibits(
        &mut s.ca,
        time_ns,
        ca_rows,
        &mut s.alerts,
        &mut s.events,
        &mut s.states,
        &mut s.inhibits,
    );
    stage_clock::leave(ca_mark);
    end_pairs_without_alert(s, tracks, time_ns);
    if let Some(ledger) = s.ca_onsets.as_mut() {
        ledger.observe(
            time_ns,
            ca_open(&s.ca),
            &s.alerts.items,
            ca.stats.rows_lost_upstream > 0,
        );
    }
    degrade_for_development_settings(s, time_ns, ca.report)?;
    Ok((msaw, ca))
}

/// What a frame's products do before they read its rows. A frame with no rows keeps every
/// callsign: the tracks are still there, only their rows are not (OA-DSP-146).
fn begin_products(
    s: &mut Surveillance,
    tracks: &[ObservedTrack],
    time_ns: i64,
) -> Result<(), String> {
    #[cfg(test)]
    if s.test_products_error {
        return Err("test: the frame's products failed".into());
    }
    if !s.unbuilt {
        prune_track_callsigns(s, tracks, time_ns);
    }
    Ok(())
}

fn run_frame_products(
    s: &mut Surveillance,
    mut context: ProductCycleContext<'_, '_, '_>,
) -> Result<ProductCycleOutput, String> {
    begin_products(s, context.tracks, context.time_ns)?;
    let traffic_block_policies = if context.include_surveillance {
        match context.policy_for_track.as_deref_mut() {
            Some(select) => {
                let mut policies = Vec::with_capacity(context.tracks.len());
                for track in context.tracks {
                    let evidence = s
                        .track_callsigns
                        .get(&track.address)
                        .copied()
                        .filter(|evidence| evidence.source_ns == track.newest_source_ns);
                    let mut policy = select(track, evidence)?;
                    if policy.address != track.address {
                        return Err("traffic policy returned a different track address".into());
                    }
                    policy.ground =
                        ground_for_block(&s.ground_transitions, track.address, context.time_ns);
                    policies.push(policy);
                }
                policies.sort_unstable_by_key(|policy| policy.address);
                Some(policies)
            }
            None => None,
        }
    } else {
        None
    };
    let mut altitude_marks = match traffic_block_policies.as_deref() {
        Some(policies) => altitude_deviation_marks(s, context.tracks, policies),
        None => {
            s.alt_conform.clear();
            s.alt_raised.clear();
            Vec::new()
        }
    };
    altitude_marks.extend(route_deviation_marks(
        s,
        context.tracks,
        traffic_block_policies.as_deref(),
        context.route_source.as_deref_mut(),
    ));
    if context.tracks_not_shown > 0 {
        // Rows the tracker lost before they reached the nets: both nets read this cycle as
        // degraded for missing input, with that count (their own lost-input account).
        let lost = u64::from(context.tracks_not_shown);
        oa_ca::ca_note_lost_input(&mut s.ca, lost);
        if let Some(service) = s.msaw.as_mut() {
            crate::msaw_bridge::regional_msaw_note_lost_input(service, lost);
        }
    }
    crate::alert_control::housekeeping(&mut s.inhibits, &mut s.ended_controls, context.time_ns);
    // Tracking has failed (OA-DSP-146): the nets that read tracks do not run, say so in the state
    // table, and show no alert, as when a net's input is lost. Their open alerts stay as they were
    // and are not shown; the first cycle after the return to tracks carries on from them.
    let raw = s.raw.is_active() || s.unbuilt;
    let (msaw, ca) = if raw {
        (None, raw_picture_nets(s, context.time_ns)?)
    } else {
        track_nets(
            s,
            context.time_ns,
            context.ca_rows,
            context.msaw_rows,
            context.tracks,
        )?
    };
    let ca_presented: Vec<_> = ca_open(&s.ca)
        .iter()
        .filter(|alert| !raw && alert.flags & oa_ca::AF_SUPPRESSED == 0)
        .copied()
        .collect();
    let ca_suppressed_open: Vec<_> = ca_open(&s.ca)
        .iter()
        .filter(|alert| !raw && alert.flags & oa_ca::AF_SUPPRESSED != 0)
        .copied()
        .collect();
    // A refused cycle loaded no rows: what is held is an earlier cycle's.
    let ca_clamped: Vec<u32> = if ca.stats.cycles == 1 {
        oa_ca::ca_clamped(&s.ca).collect()
    } else {
        Vec::new()
    };
    let (ca_closed, ca_altitude_lost) = capture_ca_logs(s);
    let ca_suppressed = oa_safety::inhibit::suppressed_log(&s.inhibits).to_vec();
    let ca_suppressed_overflow = oa_safety::inhibit::suppressed_overflow(&s.inhibits);
    latch_lost_suppressions(s);
    oa_safety::inhibit::suppressed_clear(&mut s.inhibits);
    let withheld_tracks = if context.include_surveillance {
        0
    } else {
        u32::try_from(context.tracks.len()).map_err(|_| "withheld track count overflow")?
    };
    let withheld_ca_records = if context.include_surveillance {
        0
    } else {
        // The picture of raw positions shows no alert, but the open ones are withheld, not gone:
        // they are counted, all of them whether or not a suppression hides them.
        let open = if raw {
            ca_open(&s.ca).len()
        } else {
            ca_presented.len()
        };
        let rows = open
            .checked_add(ca_closed.len())
            .and_then(|count| count.checked_add(ca_altitude_lost.len()))
            .and_then(|count| count.checked_add(ca_suppressed.len()))
            .ok_or("withheld CA record count overflow")?;
        u32::try_from(rows).map_err(|_| "withheld CA record count overflow")?
    };
    let withheld_msaw_records = if context.include_surveillance {
        0
    } else {
        let rows = msaw.as_ref().map_or_else(
            || {
                // Not run in the raw picture: the terrain warnings open when it began are held.
                Ok(s.msaw
                    .as_ref()
                    .map_or(0, crate::msaw_bridge::regional_msaw_open_count))
            },
            |frame| {
                frame
                    .open
                    .len()
                    .checked_add(frame.closed.len())
                    .and_then(|count| count.checked_add(frame.skipped.len()))
                    .ok_or("withheld MSAW record count overflow")
            },
        )?;
        u32::try_from(rows).map_err(|_| "withheld MSAW record count overflow")?
    };
    let withheld_alerts = withheld_ca_records
        .checked_add(withheld_msaw_records)
        .ok_or("withheld alert count overflow")?;
    let feeds =
        feed_statuses_with_track_period(s, context.time_ns, context.track_health_period_ns)?;
    Ok(ProductCycleOutput {
        traffic_block_policies,
        altitude_marks,
        msaw,
        ca_presented,
        ca_suppressed_open,
        ca_clamped,
        ca_closed,
        ca_altitude_lost,
        ca_suppressed,
        ca_suppressed_overflow,
        withheld_tracks,
        withheld_alerts,
        withheld_ca_records,
        withheld_msaw_records,
        feeds,
        ca_stats: ca.stats,
        ca_work_short: ca.work_short,
        ca_input_short: ca.input_short,
    })
}

/// Doubted connectors drawn solid: the first `CA_DASHED_CONNECTORS` doubted connectors drawn are
/// dashed, the rest are solid, and the CA list says how many.
fn ca_doubt_solid(pairs: &[(oa_ca::Alert, CaPairState)]) -> Result<u32, String> {
    let drawn = pairs
        .iter()
        .filter(|(alert, state)| *state == CaPairState::Drawn && ca_doubt(alert.flags))
        .count();
    u32::try_from(drawn.saturating_sub(CA_DASHED_CONNECTORS))
        .map_err(|_| "CA doubt count overflow".to_owned())
}

/// The conflict connectors and labels, then the CA list of every active pair: those drawn or
/// not, and those hidden by a suppression. Nothing is drawn when surveillance is withheld.
fn render_ca_overlay_and_list(
    s: &mut Surveillance,
    context: &ScopeRenderContext<'_>,
    names: &CaNames,
) -> Result<Option<CaOverlayStats>, String> {
    if !context.include_surveillance {
        return Ok(None);
    }
    let mut states = Vec::with_capacity(context.ca_presented.len());
    let stats = render_ca_overlay_with(
        &mut s.scope.list,
        &s.scope.view.proj,
        context.ca_presented,
        context.tracks,
        &mut states,
        &s.sizes,
    )?;
    let mut pairs: Vec<_> = context.ca_presented.iter().copied().zip(states).collect();
    pairs.extend(
        context
            .ca_suppressed_open
            .iter()
            .map(|alert| (*alert, CaPairState::Suppressed)),
    );
    let doubt_solid = ca_doubt_solid(&pairs)?;
    render_ca_list_with(
        &mut s.scope.list,
        &s.scope.view.proj,
        &pairs,
        names,
        doubt_solid,
        &s.sizes,
    )?;
    Ok(Some(stats))
}

/// Checks the targets the scope shows against the tracks, except in the raw picture, whose
/// targets are position reports and not tracks.
fn check_scope_tracks(
    raw_picture: bool,
    displayed: &oa_display::core::traffic::TargetColumns<'_>,
    tracks: &[ObservedTrack],
) -> Result<(), String> {
    if raw_picture {
        return Ok(());
    }
    check_displayed_tracks(displayed.addr, displayed.lat_e7, displayed.lon_e7, tracks)
}

/// Each displayed target is a track of the session, at the track's position. The first track of
/// an address is the one compared, and the first displayed target to fail names the error.
fn check_displayed_tracks(
    addr: &[u32],
    lat_e7: &[i32],
    lon_e7: &[i32],
    tracks: &[ObservedTrack],
) -> Result<(), String> {
    if !(addresses_ascending(addr) && tracks_ascending(tracks)) {
        return check_displayed_tracks_keyed(addr, lat_e7, lon_e7, tracks);
    }
    // Both sides ascend, so one forward pass pairs them; an address appears once among the tracks,
    // so the track found is the first of its address.
    let mut at = 0;
    for (i, &address) in addr.iter().enumerate() {
        while tracks.get(at).is_some_and(|track| track.address < address) {
            at += 1;
        }
        let track = tracks
            .get(at)
            .filter(|track| track.address == address)
            .ok_or("scope/CA identity mismatch")?;
        if required(lat_e7, i)? != track.lat_e7 || required(lon_e7, i)? != track.lon_e7 {
            return Err("scope/CA position mismatch".into());
        }
    }
    Ok(())
}

/// Whether `addr` never falls from one row to the next (a repeat allowed).
fn addresses_ascending(addr: &[u32]) -> bool {
    addr.iter().zip(addr.iter().skip(1)).all(|(a, b)| a <= b)
}

/// Whether the addresses of `tracks` strictly rise, so each appears once.
fn tracks_ascending(tracks: &[ObservedTrack]) -> bool {
    tracks
        .iter()
        .zip(tracks.iter().skip(1))
        .all(|(a, b)| a.address < b.address)
}

/// [`check_displayed_tracks`] for columns or tracks out of address order: a table of the first
/// track of each address. The answer is the same.
fn check_displayed_tracks_keyed(
    addr: &[u32],
    lat_e7: &[i32],
    lon_e7: &[i32],
    tracks: &[ObservedTrack],
) -> Result<(), String> {
    let mut first: BTreeMap<u32, (i32, i32)> = BTreeMap::new();
    for track in tracks {
        first
            .entry(track.address)
            .or_insert((track.lat_e7, track.lon_e7));
    }
    for (i, address) in addr.iter().enumerate() {
        let (lat, lon) = first.get(address).ok_or("scope/CA identity mismatch")?;
        if required(lat_e7, i)? != *lat || required(lon_e7, i)? != *lon {
            return Err("scope/CA position mismatch".into());
        }
    }
    Ok(())
}

/// The scan the table replaced, kept as the oracle of its test.
#[cfg(test)]
fn check_displayed_tracks_scan(
    addr: &[u32],
    lat_e7: &[i32],
    lon_e7: &[i32],
    tracks: &[ObservedTrack],
) -> Result<(), String> {
    for (i, &address) in addr.iter().enumerate() {
        let track = tracks
            .iter()
            .find(|track| track.address == address)
            .ok_or("scope/CA identity mismatch")?;
        if required(lat_e7, i)? != track.lat_e7 || required(lon_e7, i)? != track.lon_e7 {
            return Err("scope/CA position mismatch".into());
        }
    }
    Ok(())
}

/// Holds `evidence` as the callsign of `address`, in the session's evidence and in the table the
/// scope's targets read, so a block shows the callsign its address last reported.
fn track_callsign_set(s: &mut Surveillance, address: u32, evidence: TrackCallsignEvidence) {
    // The table is searched only when the callsign changes: most reports repeat it.
    let prior = s.track_callsigns.insert(address, evidence);
    if prior.is_none_or(|prior| prior.callsign != evidence.callsign) {
        callsigns_set(&mut s.scope_callsigns, address, evidence.callsign);
    }
}

/// Takes the callsign a track's newest report carried (none when it carried none): a callsign
/// that differs from the one held drops it, so the block shows the address until one repeats.
fn track_callsign_note(
    s: &mut Surveillance,
    address: u32,
    callsign: Option<[u8; 8]>,
    source_ns: i64,
) {
    let Some(callsign) = callsign else {
        track_callsign_drop(s, address);
        return;
    };
    // One walk of the map for the common case, a report that repeats the callsign held.
    let held_callsign = match s.track_callsigns.get_mut(&address) {
        Some(held) if held.callsign == callsign => {
            held.source_ns = source_ns;
            return;
        }
        Some(_) => true,
        None => false,
    };
    if held_callsign {
        track_callsign_drop(s, address);
    } else if s.track_callsigns.len() < s.profile.max_tracks {
        track_callsign_set(
            s,
            address,
            TrackCallsignEvidence {
                callsign,
                source_ns,
            },
        );
    }
}

/// Forgets the callsign of `address` from both: its block shows the address again.
fn track_callsign_drop(s: &mut Surveillance, address: u32) {
    // Most reports carry no callsign and have none held; the table is searched only for a held one.
    if s.track_callsigns.remove(&address).is_some() {
        callsigns_remove(&mut s.scope_callsigns, address);
    }
}

/// The scope frame of the observed tracks: the targets of `store`, the safety layer, the
/// ownership line and the `ALT` tags of the frame's altitude deviations.
fn build_scope(
    s: &mut Surveillance,
    store: &RowStore,
    context: &ScopeRenderContext<'_>,
    newest_track: i64,
    ca_inhibited: &[u32],
) -> Result<oa_scope_replay::frame::FrameInfo, String> {
    let prepare_mark = stage_clock::enter(Stage::ScopePrepare);
    let mut convert = replay_prepare(&mut s.scope, store, &s.scope_callsigns, context.time_ns);
    // Tracking has failed (OA-DSP-146): the targets are the raw reports, bare, and nothing of the
    // tracker's is drawn.
    let raw_picture = s.raw.is_active();
    if raw_picture {
        convert = prepare_raw_scope(s, context.time_ns)?;
    }
    stage_clock::leave(prepare_mark);
    let marks_mark = stage_clock::enter(Stage::ScopeMarks);
    let mut scene = std::mem::take(&mut s.scene_scratch);
    if context.include_surveillance {
        scene_marks_into(
            &mut scene,
            context.ca_presented,
            context
                .msaw
                .into_iter()
                .flat_map(|frame| frame.open.iter().map(|alert| alert.addr)),
            context.altitude_marks,
            context.traffic_block_policies.unwrap_or_default(),
            s.profile.scope_unit,
        )
    } else {
        scene.alerts.clear();
        scene.assigned.clear();
        scene.ownership.clear();
    }
    if context.include_surveillance {
        pointout_marks_into(
            &mut scene.pointouts,
            &s.pointout_pending,
            s.scope_sectors.as_deref(),
            s.profile.scope_unit,
        );
    } else {
        scene.pointouts.clear();
    }
    if let (true, Some(held)) = (context.include_surveillance, s.scope_sectors.as_deref()) {
        held_ownership_marks_into(
            &mut scene.ownership,
            held,
            context.traffic_block_policies.unwrap_or_default(),
        );
    }
    stage_clock::leave(marks_mark);
    let marks = (!scene.alerts.is_empty()
        || !scene.assigned.is_empty()
        || !scene.ownership.is_empty()
        || !scene.pointouts.is_empty())
    .then(|| BlockMarks {
        alerts: &scene.alerts,
        assigned: &scene.assigned,
        ownership: &scene.ownership,
        pointouts: &scene.pointouts,
        // The session has no acknowledge input: a tag flashes with the frame time for as long as
        // its alert is open. The altitude tag is solid (acknowledged).
        flash: flash_at(flash_clock_ns(context.time_ns)),
        ..BlockMarks::default()
    });
    let built = replay_build_prepared(
        &mut s.scope,
        &convert,
        context.time_ns,
        "REGIONAL RESEARCH",
        Some(&ReplaySafety {
            states: &s.states,
            inhibits: &s.inhibits,
            feeds: context.feeds,
            newest_track_ns: (newest_track != i64::MIN).then_some(newest_track),
            frozen_limit_ns: s.profile.frozen_limit_ns,
            use_reserved_status_header: true,
            traffic_block_policies: if raw_picture {
                Some(&s.raw.policies)
            } else {
                context.traffic_block_policies
            },
            probe: s.probe_banner,
            ca_inhibited,
            ca_r95_clamped: if context.include_surveillance {
                context.ca_clamped
            } else {
                &[]
            },
        }),
        context.ownership,
        marks.as_ref(),
    )
    .map_err(err);
    s.scene_scratch = scene;
    let info = built?;
    if raw_picture {
        let age = raw_age_line(
            s.raw.newest_age_ns(context.time_ns),
            s.raw.counts().frame.not_shown,
        );
        oa_scope_replay::frame::replay_raw_failure_banner(&mut s.scope, RAW_FAILURE_BANNER, &age)
            .map_err(err)?;
    }
    Ok(info)
}

/// Bytes the raw picture's two lines may take: the notice, and the age line at its longest with the
/// count of what is not shown.
const RAW_FAILURE_TEXT_BYTES: usize = RAW_FAILURE_BANNER.len() + 64;

/// The notice of the raw picture (OA-DSP-146).
pub const RAW_FAILURE_BANNER: &str = "TRACKING FAILED - RAW POSITIONS ONLY";

/// The line under the notice: the age of the newest position report's source stamp, to a tenth of
/// a second, and how many positions the picture could not show, when any.
fn raw_age_line(age_ns: Option<i64>, not_shown: u32) -> String {
    let mut line = match age_ns {
        Some(age) => format!(
            "NEWEST REPORT {}.{} S OLD",
            age / 1_000_000_000,
            age / 100_000_000 % 10
        ),
        None => "NO POSITION REPORT RECEIVED".to_owned(),
    };
    if not_shown > 0 {
        line.push_str(&format!("  {not_shown} NOT SHOWN"));
    }
    line
}

/// Fills the scope's targets with the bare raw positions of the frame, and the symbol-only block
/// policies that go with them. The conversion count it returns is what the stamp and the frame
/// report: the targets put in, those off the map and the positions that were invalid.
fn prepare_raw_scope(
    s: &mut Surveillance,
    time_ns: i64,
) -> Result<oa_scope_replay::rows::ConvertStats, String> {
    s.raw.fill_columns();
    let stats = oa_scope_replay::frame::replay_prepare_raw(&mut s.scope, &s.raw.columns(), time_ns)
        .map_err(err)?;
    s.raw.policies.clear();
    s.raw
        .policies
        .extend(targets_columns(&s.scope.set).addr.iter().map(|&address| {
            oa_display::core::traffic::TrafficBlockPolicy {
                address,
                detail: oa_display::core::traffic::TrafficBlockDetail::SymbolOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            }
        }));
    let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    // What the reducer could not draw is counted into the notice, never into the frame's losses: a
    // position that is not on the globe or does not project, or a table that is full, is a raw
    // picture with a count of what is missing, not a frame the session may not show.
    let frame = RawFrameStats {
        not_shown: s
            .raw
            .frame_refused_capacity()
            .saturating_add(count(stats.refused_capacity))
            .saturating_add(count(stats.invalid_positions))
            .saturating_add(count(stats.unprojectable_positions))
            .saturating_add(count(stats.conflicting_timestamps)),
        stale: count(stats.stale_addresses),
        conflicting: count(stats.conflicting_timestamps),
        refused_capacity: count(stats.refused_capacity),
    };
    s.raw.set_frame_stats(frame);
    Ok(oa_scope_replay::rows::ConvertStats {
        added: count(stats.targets_admitted),
        off_map: count(stats.off_map_positions),
        ended: frame.stale,
        ..Default::default()
    })
}

/// The time of the newest measurement applied to each snapshot row's track (OA-DSP-099); a row
/// without a track in the session's list has none (0), which the scope shows as `OLD?`.
fn measurement_times(snapshot: &TrackOutput, tracks: &[ObservedTrack]) -> Vec<i64> {
    let mut times = Vec::with_capacity(snapshot.addr.len());
    measurement_times_into(&mut times, snapshot, tracks);
    times
}

/// [`measurement_times`] into `times` (emptied first). With the rows and the tracks in address
/// order, one forward pass pairs them and nothing else is built; otherwise a table of the last
/// track of each address is.
fn measurement_times_into(times: &mut Vec<i64>, snapshot: &TrackOutput, tracks: &[ObservedTrack]) {
    times.clear();
    if !(addresses_ascending(&snapshot.addr) && tracks_ascending(tracks)) {
        let measured: BTreeMap<u32, i64> = tracks
            .iter()
            .map(|track| (track.address, track.newest_source_ns))
            .collect();
        times.extend(
            snapshot
                .addr
                .iter()
                .map(|address| measured.get(address).copied().unwrap_or(0)),
        );
        return;
    }
    let mut at = 0;
    times.extend(snapshot.addr.iter().map(|&address| {
        while tracks.get(at).is_some_and(|track| track.address < address) {
            at += 1;
        }
        tracks
            .get(at)
            .filter(|track| track.address == address)
            .map_or(0, |track| track.newest_source_ns)
    }));
}

/// The SHA-256 of the frame's visible pixels (`frame_digest`), on the SHA extensions where the CPU
/// has them (OA-SHA-005): the same digest, a fraction of the time at 3840x2160.
fn frame_digest(
    spec: &oa_display::core::raster::FrameSpec,
    buf: &[u8],
) -> Result<[u8; 32], oa_display::core::raster::RenderError> {
    frame_digest_with(spec, buf, oa_sha256_ni::hasher())
}

/// Draws the scope list and digests the frame, or leaves both to the controls redraw. With the
/// redraw to follow in this step nothing reads this raster or its digest: the redraw cuts the list
/// back to the base just captured, adds the controls and draws the whole list again, and its digest
/// replaces this one before the frame leaves the step.
fn raster_and_digest_unless_deferred(s: &mut Surveillance) -> Result<[u8; 32], String> {
    if s.defer_raster_to_controls {
        return Ok([0; 32]);
    }
    let raster_mark = stage_clock::enter(Stage::Raster);
    let rastered = raster_incremental(s);
    stage_clock::leave(raster_mark);
    rastered?;
    let digest_mark = stage_clock::enter(Stage::Digest);
    let digest = digest_incremental(s);
    stage_clock::leave(digest_mark);
    digest
}

/// Draws the scope list into the frame, only the pixel rows that changed since the last draw when
/// that is possible (the pixels are those of drawing the whole list), and applies the session's
/// brightness to the rows drawn.
fn raster_incremental(s: &mut Surveillance) -> Result<(), String> {
    let brightness = brightness_for(&s.profile)?;
    let drawn =
        oa_scope_replay::frame::replay_raster_incremental(&mut s.scope, brightness).map_err(err)?;
    match drawn {
        oa_display::core::raster_inc::Drawn::Whole => apply_session_brightness(s)?,
        oa_display::core::raster_inc::Drawn::Rows { lo, hi } if lo <= hi => {
            oa_display::core::profile::apply_brightness_rows(
                &s.scope.spec,
                &mut s.scope.buf,
                brightness,
                lo as usize,
                hi as usize,
            )
            .map_err(err)?;
        }
        oa_display::core::raster_inc::Drawn::Rows { .. } => {}
    }
    Ok(())
}

/// The digest of the frame just drawn by [`raster_incremental`], hashed from the saved state above
/// the rows that changed. With a redraw check on, the whole list is drawn and hashed beside it and
/// the two must be the same bytes and the same digest.
fn digest_incremental(s: &mut Surveillance) -> Result<[u8; 32], String> {
    // A control redraw held for its digest has none yet: the caller reads the held frames after
    // the frame is shown. A frame that cannot be held (or a check run) is hashed here.
    if s.defer_digests
        && s.redraw_check.is_empty()
        && oa_scope_replay::frame::replay_hold_digest(&mut s.scope, oa_sha256_ni::hasher())
    {
        return Ok([0; 32]);
    }
    let digest =
        oa_scope_replay::frame::replay_digest_incremental(&mut s.scope, oa_sha256_ni::hasher())
            .map_err(err)?;
    if !s.redraw_check.is_empty() {
        let spec = s.scope.spec;
        oa_display::core::raster::rasterize(&s.scope.list, &spec, &mut s.redraw_check)
            .map_err(err)?;
        let brightness = brightness_for(&s.profile)?;
        oa_display::core::profile::apply_brightness(&spec, &mut s.redraw_check, brightness)
            .map_err(err)?;
        if let Some(at) = s
            .redraw_check
            .iter()
            .zip(&s.scope.buf)
            .position(|(whole, drawn)| whole != drawn)
        {
            return Err(format!(
                "redraw check: a redrawn frame differs from the whole draw at byte {at}"
            ));
        }
        if frame_digest(&spec, &s.redraw_check).map_err(err)? != digest {
            return Err("redraw check: the digest differs from the whole frame's".into());
        }
    }
    Ok(digest)
}

/// While on, a control redraw holds its frame instead of hashing it, and the digest is taken by
/// [`surveillance_take_held_digests`] later, from the frame as it was. Turning it on makes room
/// for the held frames, once.
pub(crate) fn surveillance_defer_digests(s: &mut Surveillance, on: bool) -> Result<(), String> {
    if on {
        oa_scope_replay::frame::replay_enable_held_digests(&mut s.scope).map_err(err)?;
    }
    s.defer_digests = on;
    Ok(())
}

#[doc(hidden)]
pub(crate) fn surveillance_fail_held_digests(s: &mut Surveillance, on: bool) {
    oa_scope_replay::frame::replay_fail_held_digests(&mut s.scope, on);
}

/// How many control frames are held for their digest.
pub(crate) fn surveillance_held_digests(s: &Surveillance) -> usize {
    oa_scope_replay::frame::replay_held_digests(&s.scope)
}

/// The digests of the held control frames, oldest first, each as the text the redraw would have
/// given had it hashed at once; nothing is held after.
pub(crate) fn surveillance_take_held_digests(
    s: &mut Surveillance,
) -> [Option<Result<[u8; 32], String>>; oa_display::core::raster_inc::HELD_MAX] {
    oa_scope_replay::frame::replay_take_held_digests(&mut s.scope)
        .map(|d| d.map(|d| d.map_err(err)))
}

/// How many redraws since the session began drew only the rows that changed, and how many drew
/// the whole list.
pub(crate) fn surveillance_redraw_counts(s: &Surveillance) -> (u64, u64) {
    oa_scope_replay::frame::replay_incremental_counts(&s.scope)
}

/// Starts or stops comparing every redraw with the whole draw (a test and CI check; it allocates a
/// frame). The comparison fails the frame on any difference.
pub(crate) fn surveillance_check_redraws(s: &mut Surveillance, on: bool) -> Result<(), String> {
    s.redraw_check = if on && s.profile.render_scope {
        vec![0; s.scope.buf.len()]
    } else {
        Vec::new()
    };
    Ok(())
}

/// Adds the frame's rows to `store` (emptied for the frame) for the scope build, unless the frame
/// has no surveillance.
fn fill_scope_rows(store: &mut RowStore, context: &ScopeRenderContext<'_>) -> Result<(), String> {
    if !context.include_surveillance {
        return Ok(());
    }
    let measured_mark = stage_clock::enter(Stage::ScopeMeasured);
    let meas_ns = measurement_times(context.snapshot, context.tracks);
    stage_clock::leave(measured_mark);
    let store_mark = stage_clock::enter(Stage::ScopeStore);
    let stats =
        store_add_output(store, context.snapshot, Some(&meas_ns), context.time_ns).map_err(err)?;
    if stats.kept != stats.rows_in || store_finish(store) != 0 {
        return Err("scope input snapshot lost rows".into());
    }
    stage_clock::leave(store_mark);
    Ok(())
}

/// The safety accounting of a built frame, or the reason the frame cannot be shown: nothing
/// refused, malformed, clipped or unrepresentable, and no target under the banner.
fn checked_scope_info(
    info: &oa_scope_replay::frame::FrameInfo,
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

fn render_scope_frame(
    s: &mut Surveillance,
    context: ScopeRenderContext<'_>,
) -> Result<ScopeRenderOutput, String> {
    let build_mark = stage_clock::enter(Stage::ScopeBuild);
    let mut store = std::mem::take(&mut s.scope_rows);
    store_reset(&mut store);
    let rows_mark = stage_clock::enter(Stage::ScopeRows);
    if let Err(e) = fill_scope_rows(&mut store, &context) {
        s.scope_rows = store;
        return Err(e);
    }
    // The addresses of earlier frames that have no row now go, with their room.
    store_drop_unused(&mut store);
    stage_clock::leave(rows_mark);
    let newest_track = tracker_newest_update_ns(s.trk());
    let ca_inhibited = crate::alert_control::inhibited_addresses(
        &s.inhibits,
        context.ca_suppressed_open,
        context.time_ns,
    );
    let built = build_scope(s, &store, &context, newest_track, &ca_inhibited);
    s.scope_rows = store;
    stage_clock::leave(build_mark);
    let info = built?;
    let raw_picture = s.raw.is_active();
    let safety_stats = checked_scope_info(&info, raw_picture)?;
    let displayed = targets_columns(&s.scope.set);
    check_scope_tracks(raw_picture, &displayed, context.tracks)?;
    s.traffic_blocks.clear();
    s.symbol_only_targets.clear();
    s.symbol_only_targets.extend(blockless_targets(
        &displayed,
        if raw_picture {
            Some(&s.raw.policies)
        } else {
            context.traffic_block_policies
        },
    ));
    let mut counts = BlockCounts::default();
    let declutter_mark = stage_clock::enter(Stage::Declutter);
    let first_yield = declutter_blocks(
        &mut s.scope.list,
        &BlockPass {
            projection: &s.scope.view.proj,
            targets: &displayed,
            symbol_only: &s.symbol_only_targets,
            spans: &s.scope.spans,
            obstacle_start: None,
            keep_out: s.scope.furniture_rows,
        },
        &mut s.traffic_blocks,
        &mut counts,
        &mut s.block_grid,
    );
    stage_clock::leave(declutter_mark);
    let mut map_labels_yielded = first_yield?;
    let overlays_mark = stage_clock::enter(Stage::ScopeOverlays);
    let appended_text_start = s.scope.list.texts.x.len();
    let mut names = std::mem::take(&mut s.names_scratch);
    current_callsigns_into(&mut names, s, context.tracks);
    let ca_overlay = render_ca_overlay_and_list(s, &context, &names)?;
    // The data time and its age against the session clock, whether or not surveillance is shown.
    oa_display::core::safety::build_data_age_with(
        &mut s.scope.list,
        &s.scope.view.proj,
        (newest_track != i64::MIN).then_some(newest_track),
        context.time_ns,
        s.profile.frozen_limit_ns,
        true,
        &s.sizes,
    )
    .map_err(err)?;
    // The bounded post-placement window covers CA labels, status lines, and alert markers.
    s.priority_text_start = Some(appended_text_start);
    push_status_band(s)?;
    let msaw_markers = append_msaw_markers(
        s,
        context.include_surveillance,
        context.msaw,
        context.tracks,
        &names,
    )?;
    s.names_scratch = names;
    stage_clock::leave(overlays_mark);
    let declutter_mark = stage_clock::enter(Stage::Declutter);
    let second_yield = declutter_blocks(
        &mut s.scope.list,
        &BlockPass {
            projection: &s.scope.view.proj,
            targets: &targets_columns(&s.scope.set),
            symbol_only: &s.symbol_only_targets,
            spans: &s.scope.spans,
            obstacle_start: Some(appended_text_start),
            keep_out: s.scope.furniture_rows,
        },
        &mut s.traffic_blocks,
        &mut counts,
        &mut s.block_grid,
    );
    stage_clock::leave(declutter_mark);
    let scope_tail_mark = stage_clock::enter(Stage::ScopeTail);
    map_labels_yielded = map_labels_yielded
        .checked_add(second_yield?)
        .ok_or("map label yield count overflow")?;
    map_labels_yielded = map_labels_yielded
        .checked_add(yield_map_labels_against_appended_text(
            &mut s.scope.list,
            appended_text_start,
            &mut s.block_grid.spare_map_rows,
        )?)
        .ok_or("map label yield count overflow")?;
    s.map_labels_yielded = map_labels_yielded;
    s.data_blocks_not_placed = counts.not_placed;
    s.data_blocks_decluttered = counts.decluttered;
    #[cfg(test)]
    force_data_blocks(s);
    if context.include_surveillance && s.first_reports_enabled {
        s.first_reports_shown =
            append_first_reports(&mut s.scope.list, &s.scope.view.proj, &s.first_reports)?;
    }
    s.overlay_base = Some(capture_overlay_base(&s.scope.list)?);
    // After the base is taken: the present-controls pass cuts back to it and marks again.
    append_unplaced_marks(&mut s.scope.list, &counts)?;
    keep_marks(&mut counts, &mut s.block_grid);
    append_data_block_notice(s)?;
    stage_clock::leave(scope_tail_mark);
    let digest = raster_and_digest_unless_deferred(s)?;
    let warnings = surveillance_current_warnings(s)?;
    Ok(ScopeRenderOutput {
        ca_overlay,
        safety_stats,
        msaw_markers,
        traffic_stats: info.traffic,
        digest,
        displayed: info.convert.added,
        off_map: info.convert.off_map,
        warnings,
    })
}

/// The callsign of each track whose callsign evidence is from the track's newest report: older
/// evidence names no aircraft, and the label falls back to the address.
fn current_callsigns_into(names: &mut CaNames, s: &Surveillance, tracks: &[ObservedTrack]) {
    names.rows.clear();
    for track in tracks {
        if let Some(evidence) = s
            .track_callsigns
            .get(&track.address)
            .filter(|evidence| evidence.source_ns == track.newest_source_ns)
        {
            names.insert(track.address, evidence.callsign);
        }
    }
}

fn push_status_band(s: &mut Surveillance) -> Result<(), String> {
    let inset = regional_status_plan_for(&s.sizes)?.top_inset_px();
    let inset_i32 = i32::try_from(inset).map_err(|_| "status strip inset")?;
    oa_display::list::push_rect(
        &mut s.scope.list,
        (
            0,
            i32::try_from(LEGEND_STRIP_PX).map_err(|_| "legend strip height")? * 16,
        ),
        (
            i32::try_from(s.scope.view.proj.width).map_err(|_| "panel width")? * 16,
            inset_i32 * 16,
        ),
        oa_display::palette::BACKGROUND,
        14,
    )
    .map_err(err)?;
    oa_display::list::push_line(
        &mut s.scope.list,
        (0, inset_i32.saturating_sub(1) * 16),
        (
            i32::try_from(s.scope.view.proj.width).map_err(|_| "panel width")? * 16,
            inset_i32.saturating_sub(1) * 16,
        ),
        oa_display::palette::DIM_TEXT,
        15,
    )
    .map_err(err)
}

/// The data-block notice and the track-loss notices the current frame's strip carries, each as it
/// is drawn (the track-loss parts are joined into their own row).
fn strip_notice_parts(s: &Surveillance) -> Result<(Option<String>, Vec<String>), String> {
    let data_block = if s.data_blocks_not_placed > 0 {
        let notice =
            oa_display::core::status_strip::data_block_notice_text(s.data_blocks_not_placed)
                .map_err(err)?;
        Some(oa_display::core::text::text_str(&notice).to_owned())
    } else {
        None
    };
    let mut loss = Vec::with_capacity(4);
    if let Some(text) = &s.notice_refused_inputs {
        loss.push(text.clone());
    }
    if s.notice_tracks_not_shown > 0 {
        loss.push(tracks_not_shown_text(s.notice_tracks_not_shown));
    }
    if let Some(text) = alert_track_lost_text(&s.notice_lost_tracks) {
        loss.push(text);
    }
    if s.data_blocks_decluttered > 0 {
        let notice =
            oa_display::core::status_strip::declutter_notice_text(s.data_blocks_decluttered)
                .map_err(err)?;
        loss.push(oa_display::core::text::text_str(&notice).to_owned());
    }
    Ok((data_block, loss))
}

/// Draws `text` on the strip row `row`, within the rendered frame.
fn push_strip_notice(
    s: &mut Surveillance,
    row: oa_display::core::status_strip::StatusStripRow,
    text: &str,
) -> Result<(), String> {
    let placement = regional_status_plan_for(&s.sizes)?
        .row(row)
        .ok_or("status notice row is unavailable")?;
    let bounds = placement.bounds_for(text).map_err(err)?;
    let right = u32::try_from(bounds.x1).map_err(|_| "status notice right edge")?;
    let bottom = u32::try_from(bounds.y1).map_err(|_| "status notice bottom edge")?;
    if bounds.x0 < 0 || bounds.y0 < 0 || right > s.scope.spec.width || bottom > s.scope.spec.height
    {
        return Err("status notice exceeds the rendered frame bounds".into());
    }
    oa_display::core::list::push_text(
        &mut s.scope.list,
        (placement.x_px() * 16, placement.y_px() * 16),
        placement.size(),
        oa_display::core::list::ALIGN_LEFT,
        placement.colour(),
        placement.layer(),
        text,
    )
    .map_err(err)
}

/// The controls in force, drawn right-aligned on the strip's mode row, in the alert colour: the
/// mode label is at most 77 characters from the left margin and the notice at most 40 from the
/// right, so the two never meet at the 962 px minimum width (checked by the strip test).
fn push_alert_controls_notice(s: &mut Surveillance) -> Result<(), String> {
    use oa_display::core::status_strip::StatusStripRow;
    let Some(now_ns) = s.previous_ns else {
        return Ok(());
    };
    let (suppressions, inhibits) = crate::alert_control::alert_control_counts(&s.inhibits, now_ns);
    let ended = s.ended_controls.count(now_ns);
    let Some(text) = crate::alert_control::alert_controls_text(suppressions, inhibits, ended)
    else {
        return Ok(());
    };
    let placement = regional_status_plan_for(&s.sizes)?
        .row(StatusStripRow::Mode)
        .ok_or("status notice row is unavailable")?;
    let width = i32::try_from(s.scope.spec.width).map_err(|_| "frame width")?;
    let right = width.checked_sub(8).ok_or("frame width")?;
    oa_display::core::list::push_text(
        &mut s.scope.list,
        (right * 16, placement.y_px() * 16),
        placement.size(),
        oa_display::core::list::ALIGN_RIGHT,
        oa_display::core::palette::ALERT,
        placement.layer(),
        &text,
    )
    .map_err(err)
}

fn append_data_block_notice(s: &mut Surveillance) -> Result<(), String> {
    let unaudited = s.ended_controls.audit_unwritten();
    append_data_block_notice_with(s, unaudited)
}

/// [`append_data_block_notice`] with the count of alert ends not on the audit chain given.
fn append_data_block_notice_with(s: &mut Surveillance, unaudited: u64) -> Result<(), String> {
    use oa_display::core::status_strip::StatusStripRow;
    push_alert_controls_notice(s)?;
    let (data_block, mut loss) = strip_notice_parts(s)?;
    if let Some(text) = data_block {
        push_strip_notice(s, StatusStripRow::DataBlockOmitted, &text)?;
    }
    let max = regional_status_plan_for(&s.sizes)?
        .row(StatusStripRow::TrackLoss)
        .ok_or("track-loss notice row is unavailable")?
        .max_chars();
    let status = s.notice_route.clone().unwrap_or_default();
    // After the stop lines and before every other notice, and never dropped or cut by the row's
    // fit: a track held at 5 NM must stay on screen.
    let isr_buf = isr_text(s.notice_isr);
    let isr = (s.notice_isr > 0).then(|| oa_display::core::text::text_str(&isr_buf));
    // A raised ALT or RTE line or the holds notice: one rule fits the whole row (strip_row.rs).
    let crda_text = s.crda.as_deref().and_then(|crda| crda.notice.as_deref());
    let wake_text = s.wake.as_deref().and_then(|wake| wake.notice.as_deref());
    let codes_text = s.notice_codes.as_deref();
    if !s.notice_alt.is_empty()
        || !status.raised.is_empty()
        || s.notice_hold.is_some()
        || crda_text.is_some()
        || wake_text.is_some()
        || codes_text.is_some()
    {
        let lost = alert_track_lost_text(&s.notice_lost_tracks);
        let lead = lead_lines(s, s.notice_log_stopped, unaudited);
        let text = crate::strip_row::fit_row(
            &crate::strip_row::RowParts {
                lead,
                isr,
                alt: &s.notice_alt,
                route: &status,
                hold: s.notice_hold.as_deref(),
                // The ghosts' status and then the flights without a code are the last parts and may
                // always give way.
                rest: loss
                    .iter()
                    .map(|part| (part.clone(), lost.as_deref() == Some(part.as_str())))
                    .chain(crda_text.map(|text| (text.to_owned(), false)))
                    .chain(wake_text.map(|text| (text.to_owned(), false)))
                    .chain(codes_text.map(|text| (text.to_owned(), false)))
                    .collect(),
            },
            max,
        );
        return push_strip_notice(s, StatusStripRow::TrackLoss, &text);
    }
    // The route lines that may give way (ended, put off) lead the row, fitted to what the lead
    // lines leave.
    let lead: usize = lead_lines(s, s.notice_log_stopped, unaudited)
        .iter()
        .map(|line| line.len() + 3)
        .sum::<usize>()
        + isr.map_or(0, |text| text.len() + 3);
    let route = status.lines(max.saturating_sub(lead));
    let routed = !route.is_empty();
    loss.splice(0..0, route);
    if s.notice_log_stopped.is_some()
        || unaudited > 0
        || pointouts_unrecorded_here(s) > 0
        || isr.is_some()
    {
        let text = loss_row_with_lead_lines(s, &loss, s.notice_log_stopped, unaudited, max);
        push_strip_notice(s, StatusStripRow::TrackLoss, &text)?;
    } else if !loss.is_empty() {
        let mut text = loss.join(" | ");
        if s.notice_refused_inputs.is_some() || routed {
            // The refused-input line leads the row and the row is cut to its width, so a refusal
            // can never push the frame past its bounds.
            text.truncate(max);
        }
        push_strip_notice(s, StatusStripRow::TrackLoss, &text)?;
    }
    Ok(())
}

/// Sets the count the input-log-stopped line carries this frame (drawn on the status strip).
pub(crate) fn set_log_stopped_notice(s: &mut Surveillance, unlogged: Option<u64>) {
    s.notice_log_stopped = unlogged;
}

/// The strip line a stopped input log shows: fixed words, then how many inputs went unlogged.
pub(crate) fn log_stopped_text(unlogged: u64) -> String {
    format!("INPUT LOG STOPPED {unlogged}")
}

/// The radius of the selected aircraft's 3 NM ring, tenths of a nautical mile.
const RING_TENTHS_NM: u16 = 30;

/// The strip line for tracks marked ISR: not eligible for 3 NM separation inside a 3 NM area
/// (OA-DSP-140), counted to 999999.
pub(crate) fn isr_text(tracks: u32) -> oa_display::core::text::TextBuf {
    use oa_display::core::text::{text_new, text_push_char, text_push_dec, text_push_str};
    let mut b = text_new();
    text_push_str(&mut b, "ISR ");
    text_push_dec(&mut b, u64::from(tracks.min(ISR_SHOWN_MAX)), 0);
    if tracks > ISR_SHOWN_MAX {
        text_push_char(&mut b, b'+');
    }
    b
}

/// The most the ISR count shows; a larger one reads `999999+`.
const ISR_SHOWN_MAX: u32 = 999_999;

/// The strip line for pair-end audit records that are not on the chain.
pub(crate) fn alert_end_not_audited_text(unwritten: u64) -> String {
    format!("ALERT END NOT AUDITED {unwritten}")
}

/// The track-loss row's text with the log-stopped line and the alert-end line in it, each only
/// when it applies. The alert-track-lost line and these lines are never dropped; when the row is
/// full the other notices give way, last first. If it is still too long, the alert-track-lost line
/// goes first and the cut falls on the log lines, never on a lost alert before them.
fn loss_row_with_lead_lines(
    s: &Surveillance,
    loss: &[String],
    unlogged: Option<u64>,
    unaudited: u64,
    max: usize,
) -> String {
    let lead = lead_lines(s, unlogged, unaudited);
    let keep_first =
        |text: &str| alert_track_lost_text(&s.notice_lost_tracks).as_deref() == Some(text);
    // The ISR count follows the stop lines and is never dropped or cut before them.
    let isr_buf = isr_text(s.notice_isr);
    let isr = (s.notice_isr > 0).then(|| oa_display::core::text::text_str(&isr_buf));
    let mut parts: Vec<&str> = loss.iter().map(String::as_str).collect();
    let joined = |parts: &[&str]| {
        let mut all: Vec<&str> = lead.iter().map(String::as_str).collect();
        all.extend(isr);
        all.extend_from_slice(parts);
        all.join(" | ")
    };
    while joined(&parts).len() > max {
        match parts.iter().rposition(|part| !keep_first(part)) {
            Some(index) => {
                parts.remove(index);
            }
            None => break,
        }
    }
    let mut text = joined(&parts);
    if text.len() > max {
        parts.extend(isr);
        parts.extend(lead.iter().map(String::as_str));
        text = parts.join(" | ");
        text.truncate(max);
    }
    text
}

/// Sets the sectors the position of this scope holds, or none (OA-FLT-063).
pub(crate) fn set_scope_sectors(s: &mut Surveillance, held: Option<Vec<[u8; 8]>>) {
    s.scope_sectors = held;
}

/// Sets the point-outs left open this cutoff because their end could not be recorded (OA-FLT-071).
pub(crate) fn set_pointout_unrecorded(s: &mut Surveillance, left: crate::commands::Unrecorded) {
    s.pointout_unrecorded = left;
}

/// The strip line for point-outs whose end is not on the chain: how many this position is party to.
pub(crate) fn pointout_not_recorded_text(count: u64) -> String {
    format!("PO END NOT RECORDED {count}")
}

/// How many of the point-outs left open are between this scope's position and another: the sectors
/// the console holds when it holds any, else the profile's scope unit; with neither, none.
fn pointouts_unrecorded_here(s: &Surveillance) -> u64 {
    let ours = |unit: [u8; 8]| match s.scope_sectors.as_deref() {
        Some(held) => held.contains(&unit),
        None => s.profile.scope_unit == Some(unit),
    };
    let count = s
        .pointout_unrecorded
        .iter()
        .filter(|(from, to)| ours(*from) || ours(*to))
        .count();
    u64::try_from(count).unwrap_or(u64::MAX)
}

/// The lines that lead the track-loss row, each only when it applies: the stopped input log, the
/// alert ends not on the chain, and the point-out ends not on the chain.
fn lead_lines(s: &Surveillance, unlogged: Option<u64>, unaudited: u64) -> Vec<String> {
    let mut lead: Vec<String> = unlogged.map(log_stopped_text).into_iter().collect();
    if unaudited > 0 {
        lead.push(alert_end_not_audited_text(unaudited));
    }
    let po = pointouts_unrecorded_here(s);
    if po > 0 {
        lead.push(pointout_not_recorded_text(po));
    }
    lead
}

/// Sets the point-outs open at this cutoff (OA-DSP-141).
pub(crate) fn set_pointout_pending(
    s: &mut Surveillance,
    pending: Vec<crate::commands::PendingPointOut>,
) {
    s.pointout_pending = pending;
}

/// The ghosts of one frame as the display draws them, and the text for the track-loss row. Room
/// for [`oa_display::core::crda_ghosts::MAX_GHOSTS`] is reserved once, when the run gives a config.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone)]
pub(crate) struct CrdaDraw {
    marks: Vec<(i32, i32, u32)>,
    /// The status text of the frame without the picture count; `None` shows nothing.
    status: Option<String>,
    /// The row's text once the ghosts were drawn: the status and the count outside the picture.
    notice: Option<String>,
}

impl CrdaDraw {
    fn clear(&mut self) {
        self.marks.clear();
        self.status = None;
        self.notice = None;
    }
}

/// Reserves the display-list rows of the converging-runway ghosts and the session's own ghost
/// rows. Called once, before the first frame, and only when the run gives a config; without it
/// nothing is reserved and no frame byte changes. An analysis-only profile draws nothing and
/// reserves nothing.
pub(crate) fn surveillance_enable_crda(s: &mut Surveillance) -> Result<(), String> {
    use oa_display::core::crda_ghosts::{GHOST_CAPS, MAX_GHOSTS};
    if s.crda.is_some() {
        return Err("crda ghosts are already enabled".into());
    }
    if s.frames != 0 {
        return Err("crda ghosts must be enabled before the first frame".into());
    }
    if s.profile.render_scope {
        let caps = oa_display::traffic::caps_add(&s.scope.list.caps, &GHOST_CAPS).map_err(err)?;
        s.scope.list = oa_display::list::list_new(caps).map_err(err)?;
        oa_scope_replay::frame::replay_fit_raster_scratch(&mut s.scope).map_err(err)?;
    }
    s.crda = Some(Box::new(CrdaDraw {
        marks: Vec::with_capacity(MAX_GHOSTS),
        status: None,
        notice: None,
    }));
    Ok(())
}

/// The wake cues of one frame as the display draws them, and the text for the track-loss row.
/// Room for [`oa_display::core::wake_cue::MAX_CUES`] is reserved once, when the run gives a config.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone)]
pub(crate) struct WakeDraw {
    marks: Vec<oa_display::core::wake_cue::CueMark>,
    /// The status text of the frame without the picture count; `None` shows nothing.
    status: Option<String>,
    /// The row's text once the cues were drawn: the status and the count outside the picture.
    notice: Option<String>,
}

impl WakeDraw {
    fn clear(&mut self) {
        self.marks.clear();
        self.status = None;
        self.notice = None;
    }
}

/// Reserves the display-list rows of the wake cues. Called once, before the first frame, and only
/// when the run gives a config; without it nothing is reserved and no frame byte changes. An
/// analysis-only profile draws nothing and reserves nothing.
pub(crate) fn surveillance_enable_wake(s: &mut Surveillance) -> Result<(), String> {
    use oa_display::core::wake_cue::{CUE_CAPS, MAX_CUES};
    if s.wake.is_some() {
        return Err("wake cues are already enabled".into());
    }
    if s.frames != 0 {
        return Err("wake cues must be enabled before the first frame".into());
    }
    if s.profile.render_scope {
        let caps = oa_display::traffic::caps_add(&s.scope.list.caps, &CUE_CAPS).map_err(err)?;
        s.scope.list = oa_display::list::list_new(caps).map_err(err)?;
        oa_scope_replay::frame::replay_fit_raster_scratch(&mut s.scope).map_err(err)?;
    }
    s.wake = Some(Box::new(WakeDraw {
        marks: Vec::with_capacity(MAX_CUES),
        status: None,
        notice: None,
    }));
    Ok(())
}

/// Sets this cutoff's cues and the status text. A run without a wake config ignores it.
pub(crate) fn surveillance_set_wake(s: &mut Surveillance, frame: &crate::wake_session::WakeFrame) {
    let Some(wake) = s.wake.as_deref_mut() else {
        return;
    };
    wake.clear();
    wake.marks.extend(
        frame
            .cues
            .iter()
            .map(|cue| oa_display::core::wake_cue::CueMark {
                from_lat_e7: cue.from_lat_e7,
                from_lon_e7: cue.from_lon_e7,
                to_lat_e7: cue.to_lat_e7,
                to_lon_e7: cue.to_lon_e7,
                state: cue.state,
                predicted: cue.basis == crate::wake_session::Basis::Predicted,
                gap_tenths_nm: crate::wake_session::tenths_nm_floor(cue.basis_gap_m),
                required_tenths_nm: crate::wake_session::tenths_nm_round(cue.required_m),
            }),
    );
    wake.status = frame.strip_text(0);
}

/// The bounds, in whole pixels, of the wake cues' figures in the last frame's display list.
#[cfg(test)]
pub(crate) fn surveillance_wake_figures(
    s: &Surveillance,
) -> Vec<oa_display::core::font::TextBounds> {
    let t = &s.scope.list.texts;
    t.x.iter()
        .zip(&t.y)
        .zip(&t.size)
        .zip(&t.align)
        .zip(&t.len)
        .zip(&t.layer)
        .filter(|(_, layer)| **layer == oa_display::core::wake_cue::CUE_LAYER)
        .map(|(((((x, y), size), align), len), _)| {
            oa_display::core::font::text_block_bounds_px(
                (*x, *y),
                *size,
                *align,
                *len as usize,
                1,
                0,
            )
        })
        .collect()
}

/// The CRDA row's text of the last frame drawn, for the tests.
#[cfg(test)]
pub(crate) fn surveillance_crda_notice(s: &Surveillance) -> Option<&str> {
    s.crda.as_deref().and_then(|crda| crda.notice.as_deref())
}

/// The row's text of the last frame drawn, for the tests.
#[cfg(test)]
pub(crate) fn surveillance_wake_notice(s: &Surveillance) -> Option<&str> {
    s.wake.as_deref().and_then(|wake| wake.notice.as_deref())
}

/// Draws the cues of this cutoff on the control frame, after the traffic has been placed so that
/// no block moves for them, and fixes the row's text with the count outside the picture.
fn append_wake_cues(s: &mut Surveillance) -> Result<(), String> {
    let Some(wake) = s.wake.as_deref_mut() else {
        return Ok(());
    };
    let stats = oa_display::core::wake_cue::append_wake_cues(
        &mut s.scope.list,
        &s.scope.view.proj,
        &wake.marks,
    )
    .map_err(err)?;
    // The row's text: the status of the frame, or the count of cues with none not drawn when the
    // frame had nothing to say, then the cues off the picture and the cues drawn without figures.
    let said = wake.status.is_some() || stats.off_picture > 0 || stats.figures_not_placed > 0;
    wake.notice = said.then(|| {
        let mut text = wake
            .status
            .clone()
            .unwrap_or_else(|| format!("WAKE {} CUES, 0 NOT DRAWN", wake.marks.len()));
        if stats.off_picture > 0 {
            text.push_str(&format!(" OFF PICTURE {}", stats.off_picture));
        }
        if stats.figures_not_placed > 0 {
            text.push_str(&format!(" FIGURES NOT PLACED {}", stats.figures_not_placed));
        }
        text
    });
    Ok(())
}

/// Gives the scope the special use areas of the run and reserves the display-list rows of their
/// outlines (every outline of every area, the most a frame can draw). Called once, before the
/// first frame, and only when the run gives an area file; without it nothing is reserved and no
/// frame byte changes. An analysis-only profile draws nothing and reserves nothing.
pub(crate) fn surveillance_enable_sua(
    s: &mut Surveillance,
    set: crate::sua::SuaSet,
) -> Result<(), String> {
    if s.sua.is_some() {
        return Err("special use areas are already enabled".into());
    }
    if s.frames != 0 {
        return Err("special use areas must be enabled before the first frame".into());
    }
    if s.profile.render_scope {
        let (rings, vertices) = set.totals();
        let caps = oa_display::traffic::caps_add(
            &s.scope.list.caps,
            &oa_display::core::sua_outline::sua_caps(rings, vertices),
        )
        .map_err(err)?;
        s.scope.list = oa_display::list::list_new(caps).map_err(err)?;
        oa_scope_replay::frame::replay_fit_raster_scratch(&mut s.scope).map_err(err)?;
    }
    s.sua = Some(Box::new(set));
    Ok(())
}

/// The special use areas of the run, `None` without an area file.
pub(crate) fn surveillance_sua(s: &Surveillance) -> Option<&crate::sua::SuaSet> {
    s.sua.as_deref()
}

/// The special use areas, to set one's status.
pub(crate) fn surveillance_sua_mut(s: &mut Surveillance) -> Option<&mut crate::sua::SuaSet> {
    s.sua.as_deref_mut()
}

/// Draws the outline of every active area, under the traffic. A run with no area file draws
/// nothing.
fn append_sua_outlines(s: &mut Surveillance) -> Result<(), String> {
    let Some(set) = s.sua.as_deref() else {
        return Ok(());
    };
    if !s.profile.render_scope {
        return Ok(());
    }
    for ring in set.active_rings() {
        oa_display::core::sua_outline::append_sua_outline(
            &mut s.scope.list,
            &s.scope.view.proj,
            ring,
        )
        .map_err(err)?;
    }
    Ok(())
}

/// Has a frame without surveillance keep its rows, for a reader that needs them whatever the mode
/// shows; they are read with `surveillance_withheld_rows` after the frame.
pub(crate) fn surveillance_keep_withheld_rows(s: &mut Surveillance, keep: bool) {
    s.keep_withheld_rows = keep;
}

/// The rows of the last frame that the mode withheld, when they were asked for.
pub(crate) fn surveillance_withheld_rows(s: &Surveillance) -> Option<(&[ObservedTrack], &[u16])> {
    s.withheld_held
        .then_some((s.withheld_rows.0.as_slice(), s.withheld_rows.1.as_slice()))
}

/// Where the withheld rows' buffer is and how large it has grown, for the test that a frame in a
/// lowered mode reuses it.
#[cfg(test)]
pub(crate) fn surveillance_withheld_buffer(s: &Surveillance) -> (usize, usize) {
    (
        s.withheld_rows.0.as_ptr() as usize,
        s.withheld_rows.0.capacity(),
    )
}

/// Sets this cutoff's ghosts and the status text. A run without a CRDA config ignores it. The
/// label of a ghost is made when it is drawn, from the displayed target of its aircraft.
pub(crate) fn surveillance_set_crda(s: &mut Surveillance, frame: &crate::crda_session::CrdaFrame) {
    let Some(crda) = s.crda.as_deref_mut() else {
        return;
    };
    crda.clear();
    for ghost in &frame.ghosts {
        crda.marks.push((ghost.lat_e7, ghost.lon_e7, ghost.address));
    }
    crda.status = frame.strip_text(0);
}

/// The identity a ghost shows: line 1 of its aircraft's data block, from the same displayed
/// target (callsign, and the callsign-conflict flag), so a callsign in doubt shows as the hex
/// address. An aircraft with no displayed target shows its hex address, never a callsign.
pub(crate) fn ghost_identity(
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

/// Draws the ghosts of this cutoff on the control frame, after the traffic has been placed so
/// that no block moves for them, and fixes the row's text with the count outside the picture.
fn append_crda_ghosts(s: &mut Surveillance) -> Result<(), String> {
    use oa_display::core::crda_ghosts::{append_crda_ghosts, GhostMark, MAX_GHOSTS};
    let Some(crda) = s.crda.as_deref_mut() else {
        return Ok(());
    };
    let mut marks = [GhostMark {
        lat_e7: 0,
        lon_e7: 0,
        label: "",
    }; MAX_GHOSTS];
    let targets = targets_columns(&s.scope.set);
    let mut labels = [oa_display::core::text::text_new(); MAX_GHOSTS];
    for (label, (_, _, address)) in labels.iter_mut().zip(&crda.marks) {
        *label = ghost_identity(&targets, *address);
    }
    for ((slot, label), (lat_e7, lon_e7, _)) in marks.iter_mut().zip(&labels).zip(&crda.marks) {
        *slot = GhostMark {
            lat_e7: *lat_e7,
            lon_e7: *lon_e7,
            label: oa_display::core::text::text_str(label),
        };
    }
    let stats = append_crda_ghosts(
        &mut s.scope.list,
        &s.scope.view.proj,
        marks.get(..crda.marks.len()).unwrap_or(&[]),
    )
    .map_err(err)?;
    crda.notice = match (&crda.status, stats.off_picture) {
        (Some(text), 0) => Some(text.clone()),
        (Some(text), n) => Some(format!("{text} OFF PICTURE {n}")),
        (None, 0) => None,
        (None, n) => Some(format!(
            "CRDA {} GHOSTS, 0 NOT DRAWN OFF PICTURE {n}",
            crda.marks.len()
        )),
    };
    Ok(())
}

/// Sets the holds notice of this cutoff (drawn on the track-loss row of the strip).
pub(crate) fn set_hold_notice(s: &mut Surveillance, text: Option<String>) {
    s.notice_hold = text;
}

/// Sets the flights-without-a-code notice of this cutoff (OA-FLT-065).
pub(crate) fn set_code_notice(s: &mut Surveillance, text: Option<String>) {
    s.notice_codes = text;
}

/// Sets the line naming the inputs set aside this frame (drawn on the status strip).
pub(crate) fn set_refused_input_notice(s: &mut Surveillance, text: Option<String>) {
    s.notice_refused_inputs = text;
}

/// What one active MSAW alert shows on the scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MsawPlace {
    /// Marker drawn (budget permitting).
    OnMap,
    /// Located but outside the map area.
    OffMap,
    /// No current position.
    NoPosition,
}

/// One active MSAW alert as the list shows it.
// A7.2: cold struct, size guard waived (one per open alert, built once per frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MsawListEntry {
    address: u32,
    state: oa_display::core::alert_markers::MarkerState,
    doubt: bool,
    place: MsawPlace,
}

fn msaw_state_word(state: oa_display::core::alert_markers::MarkerState) -> &'static str {
    use oa_display::core::alert_markers::MarkerState;
    match state {
        MarkerState::Caution => "CAUTION",
        MarkerState::Warning => "WARNING",
        MarkerState::ProtectionLost => "LOST",
    }
}

/// One row of the MSAW list: identity, state, a `?` when any doubt flag is set, and why the
/// marker cannot be drawn, if it cannot.
fn msaw_list_row(entry: &MsawListEntry, names: &CaNames) -> String {
    format!(
        "{} {}{}{}",
        ca_identity(names, entry.address),
        msaw_state_word(entry.state),
        if entry.doubt { "?" } else { "" },
        match entry.place {
            MsawPlace::OnMap => "",
            MsawPlace::OffMap => " OFF MAP",
            MsawPlace::NoPosition => " NO POSITION",
        }
    )
}

/// The MSAW list, at the top left of the scope below the status band: a heading `LA <n>` (n the
/// active alerts, marker or not) and one row per alert, laid out as the CA list is. Alerts whose
/// marker cannot be drawn come first, then by severity, so the rows left off when they run out
/// (`LA <n> (+<k> NOT LISTED)`) are the least severe alerts that show on the scope. Nothing is
/// drawn for no alerts.
#[cfg(test)]
fn render_msaw_list(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    entries: &[MsawListEntry],
    names: &CaNames,
) -> Result<CaListStats, String> {
    render_msaw_list_with(list, projection, entries, names, &TEXT_SIZES_TODAY)
}

/// [`render_msaw_list`] with the rows at `sizes.alert_list` on the pitch that follows it.
fn render_msaw_list_with(
    list: &mut oa_display::core::list::DisplayList,
    projection: &oa_display::core::project::Projection,
    entries: &[MsawListEntry],
    names: &CaNames,
    sizes: &TextSizes,
) -> Result<CaListStats, String> {
    let pitch = alert_list_pitch(sizes.alert_list)?;
    use oa_display::core::alert_markers::MarkerState;
    let total = u32::try_from(entries.len()).map_err(|_| "MSAW list alert count overflow")?;
    if entries.is_empty() {
        return Ok(CaListStats::default());
    }
    let mut order: Vec<&MsawListEntry> = entries.iter().collect();
    // Stable: no marker first, then warnings and protection losses before cautions.
    order.sort_by_key(|entry| {
        (
            entry.place == MsawPlace::OnMap,
            entry.state == MarkerState::Caution,
        )
    });
    let listed = order.len().min(MSAW_LIST_ROWS);
    let not_listed = u32::try_from(order.len() - listed).map_err(|_| "MSAW list overflow")?;
    let heading = if not_listed == 0 {
        format!("LA {total}")
    } else {
        format!("LA {total} (+{not_listed} NOT LISTED)")
    };
    let x = CA_LIST_MARGIN_PX * 16;
    let top = alert_list_band_top(projection, sizes)? + CA_LIST_MARGIN_PX;
    let texts = std::iter::once(heading).chain(
        order
            .iter()
            .take(listed)
            .map(|entry| msaw_list_row(entry, names)),
    );
    for (row, text) in texts.enumerate() {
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
    Ok(CaListStats { total, not_listed })
}

fn append_msaw_markers(
    s: &mut Surveillance,
    include_surveillance: bool,
    msaw: Option<&crate::msaw_bridge::RegionalMsawFrame>,
    tracks: &[ObservedTrack],
    names: &CaNames,
) -> Result<Option<oa_display::core::alert_markers::MarkerStats>, String> {
    if !include_surveillance {
        return Ok(None);
    }
    let Some(frame) = msaw else {
        return Ok(None);
    };
    use oa_display::core::alert_markers::{AlertMarker, MarkerState, NO_POSITION_E7};
    let mut markers = Vec::with_capacity(frame.open.len());
    let mut entries = Vec::with_capacity(frame.open.len());
    for alert in &frame.open {
        let position = tracks.iter().find(|track| track.address == alert.addr);
        let state = if frame.stats.is_none() || alert.end_reason != oa_msaw::END_CLEAR {
            MarkerState::ProtectionLost
        } else {
            match alert.peak {
                oa_msaw::Grade::Caution => MarkerState::Caution,
                oa_msaw::Grade::Warning => MarkerState::Warning,
            }
        };
        let doubt = msaw_doubt(alert.flags);
        markers.push((
            AlertMarker {
                address: alert.addr,
                lat_e7: position.map_or(NO_POSITION_E7, |track| track.lat_e7),
                lon_e7: position.map_or(NO_POSITION_E7, |track| track.lon_e7),
                state,
                position_known: u8::from(position.is_some()),
                reserved: [0; 2],
            },
            doubt,
        ));
        entries.push(MsawListEntry {
            address: alert.addr,
            state,
            doubt,
            place: match position {
                None => MsawPlace::NoPosition,
                Some(track)
                    if oa_display::core::alert_markers::marker_on_map(
                        &s.scope.view.proj,
                        track.lat_e7,
                        track.lon_e7,
                    ) =>
                {
                    MsawPlace::OnMap
                }
                Some(_) => MsawPlace::OffMap,
            },
        });
    }
    markers.sort_by_key(|(marker, _)| marker.address);
    entries.sort_by_key(|entry| entry.address);
    let (markers, doubts): (Vec<_>, Vec<_>) = markers.into_iter().unzip();
    let stats = oa_display::core::alert_markers::append_alert_markers_with_doubt_with(
        &mut s.scope.list,
        &s.scope.view.proj,
        &markers,
        &doubts,
        s.msaw_marker_budget,
        oa_display::core::alert_markers::ProducerRefusalCounts {
            caution: frame.open_table_refused_caution,
            warning: frame.open_table_refused_warning,
        },
        &s.sizes,
    )
    .map_err(err)?;
    render_msaw_list_with(
        &mut s.scope.list,
        &s.scope.view.proj,
        &entries,
        names,
        &s.sizes,
    )?;
    Ok(Some(stats))
}

fn scope_warnings(list: &DisplayList) -> Result<Vec<String>, String> {
    if list.texts.start.len() > 100_000 {
        return Err("scope text evidence budget exceeded".into());
    }
    let mut warnings = Vec::new();
    for (start, len) in list.texts.start.iter().zip(&list.texts.len) {
        let start = usize::try_from(*start).map_err(|_| "text offset")?;
        let end = start
            .checked_add(usize::try_from(*len).map_err(|_| "text length")?)
            .ok_or("text span overflow")?;
        let text = list.text.get(start..end).ok_or("invalid scope text span")?;
        if text.is_empty() {
            continue;
        }
        if [
            "TRACKING FAILED",
            "FEED ",
            "PICTURE ",
            "MSAW ",
            "AREA ",
            "APPROACH ",
            "CONFLICT ",
        ]
        .iter()
        .any(|prefix| text.starts_with(prefix))
        {
            warnings.push(text.to_owned());
        }
    }
    Ok(warnings)
}

pub(crate) fn surveillance_current_warnings(s: &Surveillance) -> Result<Vec<String>, String> {
    let mut warnings = scope_warnings(&s.scope.list)?;
    if s.map_labels_yielded > 0 {
        warnings.push(format!("MAP LABELS YIELDED: {}", s.map_labels_yielded));
    }
    let (data_block, loss) = strip_notice_parts(s)?;
    warnings.extend(data_block);
    if s.notice_isr > 0 {
        warnings.push(oa_display::core::text::text_str(&isr_text(s.notice_isr)).to_owned());
    }
    warnings.extend(loss);
    warnings.extend(s.notice_hold.iter().cloned());
    warnings.extend(s.notice_codes.iter().cloned());
    let mut line = oa_display::core::text::text_new();
    let banner = &s.probe_banner;
    if oa_display::core::safety::probe_degraded_line(&mut line, banner) {
        warnings.push(oa_display::core::text::text_str(&line).to_owned());
    }
    if oa_display::core::safety::probe_sua_line(&mut line, banner) {
        warnings.push(oa_display::core::text::text_str(&line).to_owned());
    }
    Ok(warnings)
}

/// Confirmed tracks flagged low quality, and tentative tracks, for the frame being finished.
fn quality_counts(s: &Surveillance, flags: &[u16]) -> Result<(u32, u32), String> {
    let low_quality = u32::try_from(
        flags
            .iter()
            .filter(|flag| **flag & O_LOW_QUALITY != 0)
            .count(),
    )
    .map_err(|_| "low-quality track count overflow")?;
    let tentative =
        u32::try_from(tracker_counts(s.trk()).0).map_err(|_| "tentative track count overflow")?;
    Ok((low_quality, tentative))
}

/// What a finished frame carries from the scope render, or from the projection digest when the
/// profile renders no scope.
struct FrameRender {
    ca_overlay: Option<CaOverlayStats>,
    safety_stats: Option<SafetyStats>,
    msaw_markers: Option<oa_display::core::alert_markers::MarkerStats>,
    traffic_stats: Option<oa_display::core::traffic::TrafficStats>,
    digest: [u8; 32],
    displayed: u32,
    off_map: u32,
    warnings: Vec<String>,
}

fn render_or_project(
    s: &mut Surveillance,
    context: ScopeRenderContext<'_>,
) -> Result<FrameRender, String> {
    if !s.profile.render_scope {
        let digest_mark = stage_clock::enter(Stage::Digest);
        let digest = if context.include_surveillance {
            offline_projection_digest(context.time_ns, context.tracks, context.ca_presented)
        } else {
            offline_projection_digest(context.time_ns, &[], &[])
        };
        stage_clock::leave(digest_mark);
        let digest = digest?;
        return Ok(FrameRender {
            ca_overlay: None,
            safety_stats: None,
            msaw_markers: None,
            traffic_stats: None,
            digest,
            displayed: 0,
            off_map: 0,
            warnings: Vec::new(),
        });
    }
    let rendered = render_scope_frame(s, context)?;
    Ok(FrameRender {
        ca_overlay: rendered.ca_overlay,
        safety_stats: Some(rendered.safety_stats),
        msaw_markers: rendered.msaw_markers,
        traffic_stats: Some(rendered.traffic_stats),
        digest: rendered.digest,
        displayed: rendered.displayed,
        off_map: rendered.off_map,
        warnings: rendered.warnings,
    })
}

fn surveillance_finish_with_policy(
    s: &mut Surveillance,
    ownership: Option<&OwnershipStatus>,
    include_surveillance: bool,
    unavailable_reason: Option<ProductUnavailableReason>,
    policy_for_track: Option<&mut TrafficPolicySelector<'_>>,
    track_health_period_ns: i64,
    route_source: Option<&mut dyn crate::route_conform::RouteSource>,
) -> Result<SurveillanceFrame, String> {
    let time_ns = finish_frame_preconditions(s, include_surveillance, unavailable_reason)?;
    // From this point the tracker, CA and scope are mutated. Any later error makes this object
    // terminal so callers cannot append events to or retry the partially completed frame.
    s.failed = true;
    s.unbuilt = false;
    let asked_for_tracks = include_surveillance;
    let (prepared, include_surveillance, unavailable_reason) =
        match prepare_current_frame_rows(s, time_ns) {
            Ok(prepared) => (prepared, include_surveillance, unavailable_reason),
            // A capacity or overflow failure of the tracker's output (OA-DSP-146): the frame has
            // no rows and the session goes on. A frame that was to show tracks is the raw picture,
            // the same as when tracking fails; a frame the mode withheld keeps its own reason.
            // Counted and logged either way. Any other failure ends the session, as before.
            Err(error) => {
                let Some(text) = recoverable_build_error(&error) else {
                    return Err(error);
                };
                s.raw.note_build_failure(time_ns, asked_for_tracks, text);
                s.unbuilt = true;
                let reason = if asked_for_tracks {
                    Some(ProductUnavailableReason::TrackingFailed)
                } else {
                    unavailable_reason
                };
                (unbuilt_rows(s), false, reason)
            }
        };
    let PreparedFrameRows {
        snapshot,
        mut ca_rows,
        mut tracks,
        mut flags,
        msaw_rows,
        msaw_altitude_source_unknown,
        ca_rate_unknown_rows,
        ca_rate_unknown_causes,
        ca_rate_outcomes,
        msaw_rate_unknown_rows,
        duplicate_rows_replaced,
        live_without_row,
        live_now,
    } = prepared;
    // The 3 NM verdicts: a track in a 3 NM area that is not eligible is marked for conflict alert
    // and counted for the strip (OA-CA-070, OA-DSP-140).
    s.separation.classify(&mut ca_rows);
    if include_surveillance {
        s.notice_isr = s.separation.isr_tracks();
    }
    let FrameLoss {
        stats: stats_now,
        delta: stats_delta,
        loss: track_loss,
    } = account_frame_loss(
        s,
        time_ns,
        include_surveillance,
        &live_without_row,
        &live_now,
    );
    let products = run_frame_products(
        s,
        ProductCycleContext {
            time_ns,
            include_surveillance,
            track_health_period_ns,
            tracks: &tracks,
            ca_rows: &ca_rows,
            msaw_rows: &msaw_rows,
            policy_for_track,
            route_source,
            tracks_not_shown: if include_surveillance {
                track_loss.tracks_not_shown
            } else {
                0
            },
        },
    )?;
    let ProductCycleOutput {
        traffic_block_policies,
        altitude_marks,
        msaw,
        ca_presented,
        ca_suppressed_open,
        ca_clamped,
        ca_closed,
        ca_altitude_lost,
        ca_suppressed,
        ca_suppressed_overflow,
        withheld_tracks,
        withheld_alerts,
        withheld_ca_records,
        withheld_msaw_records,
        feeds,
        ca_stats,
        ca_work_short,
        ca_input_short,
    } = products;
    let msaw_configured = msaw.is_some();
    let FrameRender {
        ca_overlay,
        safety_stats,
        msaw_markers,
        traffic_stats,
        digest,
        displayed,
        off_map,
        warnings,
    } = render_or_project(
        s,
        ScopeRenderContext {
            time_ns,
            include_surveillance,
            ownership,
            snapshot: &snapshot,
            tracks: &tracks,
            ca_presented: &ca_presented,
            ca_suppressed_open: &ca_suppressed_open,
            ca_clamped: &ca_clamped,
            feeds: &feeds,
            traffic_block_policies: traffic_block_policies.as_deref(),
            altitude_marks: &altitude_marks,
            msaw: msaw.as_ref(),
        },
    )?;
    // Every open conflict, suppressed or not: a suppressed one is still a conflict.
    let alerting: Vec<u32> = ca_open(&s.ca)
        .iter()
        .flat_map(|alert| [alert.addr_a, alert.addr_b])
        .chain(
            msaw.iter()
                .flat_map(|frame| frame.open.iter().map(|alert| alert.addr)),
        )
        .collect();
    s.loss.finish_frame(&stats_now, alerting);
    let track_transport_seen_ns = s.seen.first().copied().flatten();
    let (low_quality_tracks, tentative_tracks) = quality_counts(s, &flags)?;
    s.completed = true;
    s.failed = false;
    s.withheld_held = false;
    let unbuilt = std::mem::take(&mut s.unbuilt);
    if !include_surveillance {
        // No rows were built, so none are held: a reader of them (the mode C intruder alert) is told
        // the tracks are unavailable, and clears its pairs for the frame as for any unavailable frame.
        if s.keep_withheld_rows && !unbuilt {
            let (held_tracks, held_flags) = &mut s.withheld_rows;
            held_tracks.clear();
            held_tracks.extend_from_slice(&tracks);
            held_flags.clear();
            held_flags.extend_from_slice(&flags);
            s.withheld_held = true;
        }
        tracks.clear();
        flags.clear();
    }
    s.frame_scratch = Some(FrameScratch {
        snapshot,
        ca_rows,
        msaw_rows,
        live_without_row,
        live_now,
    });
    Ok(SurveillanceFrame {
        time_ns,
        raster_rendered: s.profile.render_scope,
        traffic_stats,
        tracks,
        flags,
        frame_sha256: digest,
        ca_open: ca_presented,
        ca_overlay,
        ca_closed,
        ca_altitude_lost,
        ca_suppressed,
        ca_suppressed_overflow,
        msaw,
        msaw_markers,
        msaw_altitude_source_unknown,
        ca_rate_unknown_rows,
        ca_rate_unknown_causes,
        ca_rate_outcomes,
        msaw_rate_unknown_rows,
        ca_stats,
        ca_work_short,
        ca_input_short,
        tracker_stats: stats_now,
        tracker_stats_delta: stats_delta,
        track_loss,
        track_transport_seen_ns,
        track_measurement_seen_ns: s.track_measurement_seen_ns,
        feeds,
        safety_stats,
        track_product: product_availability(include_surveillance, true, unavailable_reason)?,
        ca_product: product_availability(include_surveillance, true, unavailable_reason)?,
        msaw_product: product_availability(
            include_surveillance,
            msaw_configured,
            unavailable_reason,
        )?,
        surveillance_withheld: !include_surveillance,
        withheld_tracks,
        withheld_alerts,
        withheld_ca_records,
        withheld_msaw_records,
        measurement_rejections: s.measurement_rejections,
        altitude_out_of_range: s.altitude_out_of_range,
        tracks_dropped_in_outage: s.tracks_dropped_in_outage,
        baro_table_full: s.baro_table_full,
        low_quality_tracks,
        tentative_tracks,
        first_reports: first_report_stats(s),
        ground_transitions_applied: s.ground_transitions_applied,
        ground_transitions_unmatched: s.ground_transitions_unmatched,
        ground_transitions_stale: s.ground_transitions_stale,
        duplicate_rows_replaced,
        displayed,
        off_map,
        warnings,
    })
}

/// What the tracker counted this frame, and the account of the aircraft it left out.
struct FrameLoss {
    stats: TrackerStats,
    delta: TrackerStats,
    loss: TrackLossFrame,
}

/// Counts the aircraft that may be missing from the frame (the tracker's refusals, and the live
/// confirmed tracks with no row) and the tracks it dropped, and sets the notices the strip carries.
fn account_frame_loss(
    s: &mut Surveillance,
    time_ns: i64,
    include_surveillance: bool,
    live_without_row: &[u32],
    live_now: &[u32],
) -> FrameLoss {
    let stats = *tracker_stats(s.trk());
    let delta = tracker_stats_delta(&stats, &s.loss.stats_prev);
    let (tracks_not_shown, basis) = s.loss.not_shown(&stats, live_without_row);
    // The callsign evidence is read before the products prune it with the dropped tracks.
    let callsigns = &s.track_callsigns;
    let (tracks_dropped, alerting_track_dropped) = s.loss.drops(
        &stats,
        oa_track::tracker_log(tracker_of(&s.fusion, &s.tracker)),
        live_now,
        time_ns,
        &|address| lost_track_label(callsigns, address),
    );
    // The reader has the entries; the next frame's ends start an empty log.
    match s.fusion.as_mut() {
        Some(radar) => radar.log_clear(),
        None => oa_track::tracker_log_clear(&mut s.tracker),
    }
    s.loss.log_drained();
    let alert_track_lost = s.loss.shown_lost(time_ns);
    if include_surveillance {
        s.notice_tracks_not_shown = tracks_not_shown;
        s.notice_lost_tracks = alert_track_lost.clone();
    }
    FrameLoss {
        stats,
        delta,
        loss: TrackLossFrame {
            tracks_not_shown,
            basis,
            live_without_row: u32::try_from(live_without_row.len()).unwrap_or(u32::MAX),
            tracks_dropped,
            alerting_track_dropped,
            alert_track_lost,
        },
    }
}

fn finish_frame_preconditions(
    s: &Surveillance,
    include_surveillance: bool,
    unavailable_reason: Option<ProductUnavailableReason>,
) -> Result<i64, String> {
    if !include_surveillance && unavailable_reason.is_none() {
        return Err("withheld surveillance products require a named reason".into());
    }
    if s.failed {
        return Err("surveillance failed; reconstruct from the admitted input prefix".into());
    }
    if s.completed {
        return Err("frame already completed or not begun".into());
    }
    s.previous_ns
        .ok_or_else(|| "no admitted receipt group".into())
}

fn product_availability(
    include_surveillance: bool,
    configured: bool,
    reason: Option<ProductUnavailableReason>,
) -> Result<ProductAvailability, String> {
    if include_surveillance && configured {
        return Ok(ProductAvailability::Available);
    }
    if include_surveillance {
        return Ok(ProductAvailability::NotConfigured);
    }
    reason
        .map(ProductAvailability::Withheld)
        .ok_or_else(|| "withheld surveillance products require a named reason".into())
}

// A3 exception: these per-target identity, text-span, center, and measured-box fields are read
// together in each bounded placement pass; the cache is cleared at every new scan.
#[derive(Clone, Copy)]
#[repr(C)]
struct BlockGroup {
    address: u32,
    start: u32,
    end: u32,
    center: (i32, i32),
    original: TextBounds,
    original_lengths: [u8; MAX_BLOCK_LINES],
    /// 0, or one more than the number of placed blocks (of the pass that set it) that, with the
    /// symbols and the view, took every candidate place of the block ([`every_place_is_taken`]);
    /// only trusted while the symbols and the view are those it was worked out against and those
    /// placed blocks are still placed.
    taken_by: u16,
}
// A7: packed 44-byte per-target record; +8 bytes are the six original u8 text lengths (the most rows a
// block has: the callsign, the altitude, the tags, line 3 and Mode A, and a row for the alert tag)
// for redraw restoration, and the two flags above, padded to the alignment. At the selected-profile maximum of 4,096 groups
// this is 180,224 bytes per frame.
const _: () = assert!(core::mem::size_of::<BlockGroup>() == 44);

/// What one declutter pass did to the blocks: blocks left off the scope, blocks placed shortened,
/// and the symbols (1/16 pixel) of the unplaced blocks that held a tag, which get the dashed mark
/// of [`append_unplaced_marks`] once the last pass of the frame is done.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BlockCounts {
    not_placed: usize,
    decluttered: usize,
    unplaced_marks: Vec<(i32, i32)>,
}

/// Starts a pass's counts from nothing, in the buffer the last frame's marks were kept in.
fn begin_counts(counts: &mut BlockCounts, grid: &mut BlockGrid) {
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
fn keep_marks(counts: &mut BlockCounts, grid: &mut BlockGrid) {
    grid.spare_marks = std::mem::take(&mut counts.unplaced_marks);
}

/// Draws the dashed outline of every symbol whose block could not be placed and held a doubt tag
/// (`oa_display::core::traffic::push_unplaced_mark`). Called after the last placement pass of a
/// frame, because it adds lines and a later pass would not remove them.
fn append_unplaced_marks(list: &mut DisplayList, counts: &BlockCounts) -> Result<(), String> {
    for &center in &counts.unplaced_marks {
        oa_display::core::traffic::push_unplaced_mark(list, center).map_err(err)?;
    }
    Ok(())
}

/// The addresses whose policy is symbol-only and that have no tag to show: the targets drawn with
/// no block at all. A symbol-only target with a doubt tag has a one-line block like any other.
fn blockless_targets(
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
            (policy.detail == oa_display::core::traffic::TrafficBlockDetail::SymbolOnly
                && !doubt_tags_present(policy_flags(flags, policy)))
            .then_some(address)
        })
        .collect();
    out.sort_unstable();
    out
}

fn block_group_text_span(group: &BlockGroup) -> Result<(usize, usize), String> {
    Ok((
        usize::try_from(group.start).map_err(|_| "traffic block start is unrepresentable")?,
        usize::try_from(group.end).map_err(|_| "traffic block end is unrepresentable")?,
    ))
}

fn text_at(list: &DisplayList, row: usize) -> &str {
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

fn block_bounds(list: &DisplayList, start: usize, end: usize) -> Result<TextBounds, String> {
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

pub(crate) fn overlap_area(a: TextBounds, b: TextBounds) -> i64 {
    i64::from((a.x1.min(b.x1) - a.x0.max(b.x0)).max(0))
        .saturating_mul(i64::from((a.y1.min(b.y1) - a.y0.max(b.y0)).max(0)))
}

fn symbol_bounds(center: (i32, i32)) -> TextBounds {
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
#[cfg(test)]
#[derive(Clone, Copy)]
#[repr(C)]
struct BlockPlacementObstacles<'a> {
    placed: &'a [TextBounds],
    priority: &'a [TextBounds],
}
#[cfg(test)]
const _: () = assert!(core::mem::size_of::<BlockPlacementObstacles<'_>>() == 32);

/// What a candidate block position is tested against. Every method is a sum or an any over the
/// obstacles it names, so the order in which an implementation visits them cannot change a result.
trait BlockObstacles {
    /// Total overlap area with the warning text, which a block must never cover.
    fn priority_overlap(&self, candidate: TextBounds) -> i64;
    /// Total overlap area with the placed blocks and the symbols, and with the map labels when
    /// `with_map` is set.
    fn ordinary_overlap(&self, candidate: TextBounds, with_map: bool) -> i64;
    /// Whether warning text, a placed block or a symbol overlaps `bounds`.
    fn blocked(&self, bounds: TextBounds) -> bool;
    /// Whether a symbol or a placed block overlaps `bounds`: [`BlockObstacles::blocked`] but for
    /// the warning text.
    #[cfg(test)]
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
enum LeaderLevel {
    /// Every other block and every other leader line.
    Lines,
    /// Every other block.
    Blocks,
    /// Nothing: the leader line is not asked about.
    Off,
}

/// The obstacles as the exhaustive placement tests them: every one, in turn.
#[cfg(test)]
struct BruteScene<'a> {
    obstacles: BlockPlacementObstacles<'a>,
    symbols: &'a [(i32, i32)],
    labels: &'a [(usize, TextBounds)],
}

#[cfg(test)]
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

    #[cfg(test)]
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
type LeaderLine = ((i32, i32), (i32, i32));

/// The leader line from the symbol at `center` (1/16 pixel) to a block at `bounds`.
fn leader_line_of(center: (i32, i32), bounds: TextBounds) -> LeaderLine {
    oa_display::core::block_places::leader_line(
        center,
        [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
    )
}

/// Whether the leader line `line` (1/16 pixel) passes through the block `bounds`.
fn line_crosses_block(line: LeaderLine, bounds: TextBounds) -> bool {
    oa_display::core::block_places::segment_crosses_box(
        line,
        [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
    )
}

/// The box (pixels) of a leader line (1/16 pixel), as a query of the grid.
fn line_query(line: LeaderLine) -> TextBounds {
    let [x0, y0, x1, y1] = oa_display::core::block_places::segment_bounds(line);
    TextBounds { x0, y0, x1, y1 }
}

/// The obstacles of one declutter pass, looked up through the grid: only those in the cells a
/// candidate covers are tested, and the sums are the same as the exhaustive ones.
struct GridScene<'a> {
    /// The questions asked of the scene, by kind: places tested for every place taken, places
    /// tested for a clear one, places scored. For the stage table only.
    probes: std::cell::Cell<[u32; 3]>,
    grid: &'a BlockGrid,
    priority: &'a [TextBounds],
    placed: &'a [TextBounds],
    /// The leader line of each placed block, by the same index (no length when it has none).
    leaders: &'a [LeaderLine],
    /// The place each block had last time, by address.
    places: &'a [(u32, u8)],
    symbols: &'a [TextBounds],
    labels: &'a [(usize, TextBounds)],
    #[cfg(test)]
    centers: &'a [(i32, i32)],
}

impl GridScene<'_> {
    fn count_probe(&self, kind: usize) {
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

    #[cfg(test)]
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
const BLOCK_PLACEMENT_DIRECTIONS: [(i32, i32); 8] = oa_display::core::block_places::DIRECTIONS;
const BLOCK_PLACEMENT_BASE_DISTANCES_PX: [i32; 4] = oa_display::core::block_places::RINGS_PX;
const BLOCK_PLACEMENT_FALLBACK_PX: i32 = oa_display::core::block_places::OUTER_RING_PX;
/// The base rings of every direction plus at most eight outer-ring candidates.
const BLOCK_PLACEMENT_MAX_CANDIDATES: usize =
    BLOCK_PLACEMENT_DIRECTIONS.len() * (BLOCK_PLACEMENT_BASE_DISTANCES_PX.len() + 1);
const _: () = assert!(BLOCK_PLACEMENT_MAX_CANDIDATES == 40);

/// The exhaustive placement of a block, as the tests state it.
#[cfg(test)]
fn choose_block_bounds(
    center: (i32, i32),
    width: i32,
    height: i32,
    obstacles: BlockPlacementObstacles<'_>,
    symbols: &[(i32, i32)],
    map_labels: &[(usize, TextBounds)],
    projection: &Projection,
) -> TextBounds {
    let scene = BruteScene {
        obstacles,
        symbols,
        labels: map_labels,
    };
    place_block_bounds(center, width, height, &scene, (true, false), projection)
}

/// The best of the candidate positions around `center` for a block `width` by `height`, with the
/// map labels counted as soft costs when `with_map` is set.
fn place_block_bounds(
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
fn placement_view(projection: &Projection) -> TextBounds {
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
#[cfg(test)]
fn every_place_is_taken(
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
fn place_candidate(center: (i32, i32), width: i32, height: i32, bit: usize) -> TextBounds {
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
const CAPPED_MASK: u64 = 1 << 63;

/// Whether the place `bit` is within the leader cap.
fn bit_in_reach(bit: usize) -> bool {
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
const RINGS_WITH_OUTER: usize = BLOCK_PLACEMENT_BASE_DISTANCES_PX.len() + 1;

/// Whether the place `bit` is not wholly in the view.
fn place_is_outside(candidate: TextBounds, view: TextBounds) -> bool {
    overlap_area(candidate, candidate).saturating_sub(overlap_area(candidate, view)) != 0
}

/// The places of a block that are taken by the view or a symbol, one bit for each of the 40
/// candidate places (bit `ring * 8 + direction`, the outer ring last): the
/// place is not wholly in the view, or a symbol is on it. This is all of what takes a place
/// that stays the same while the symbols and the view do; placed blocks and warning text come
/// and go and are asked of the scene for the places left. For a `capped` block the places beyond
/// the leader cap are set without being asked, since its search never tries them, and bit 63 says
/// so ([`CAPPED_MASK`]): the mask of a block that is not capped is not the same.
fn view_symbol_mask(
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
fn every_place_is_taken_given(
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
struct ClearSearch<F: Fn(TextBounds) -> u8> {
    /// The places the view or a symbol takes ([`view_symbol_mask`]), when known.
    taken: Option<u64>,
    /// Whether a place beyond the leader cap is skipped.
    capped: bool,
    /// The place the block had last time, which is tried first in its ring.
    previous: Option<usize>,
    /// Asked of a place clear of everything else: 0 for a place the caller wants, 1 for one it
    /// takes when none is wanted, 2 for one it takes when there is no other. The first place of
    /// the lowest rank is found.
    rank: F,
}

/// The first candidate position, in the order [`place_block_bounds`] tries them, that is wholly in
/// view and touches no warning text, placed block or symbol; none when every one does. The rings
/// are tried nearest first and the outer one last. This is what [`place_block_bounds`] returns
/// without the map labels whenever that result is a clear place (its cost is then (0, 0, 0), which
/// no other candidate beats, and the first holder keeps it), and a block whose best place is not
/// clear is shortened or left off, so the place is not needed. Each candidate is tested for a
/// single hit, with no sum.
#[cfg(test)]
fn first_clear_block_bounds(
    center: (i32, i32),
    width: i32,
    height: i32,
    scene: &impl BlockObstacles,
    projection: &Projection,
    (taken, capped): (Option<u64>, bool),
) -> Option<TextBounds> {
    let search = ClearSearch {
        taken,
        capped,
        previous: None,
        rank: |_| 0,
    };
    first_clear_searched(center, (width, height), scene, projection, &search).map(|(at, _)| at)
}

/// [`first_clear_block_bounds`] with a [`ClearSearch`]: the clear place and its number.
fn first_clear_searched(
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

/// The placement that costs every candidate in full, as the tests state it.
#[cfg(test)]
fn place_block_bounds_all_costs(
    center: (i32, i32),
    width: i32,
    height: i32,
    scene: &impl BlockObstacles,
    with_map: bool,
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
    let score_candidate = |dx: i32, dy: i32, distance: i32| {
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
        let ordinary_overlap = scene.ordinary_overlap(candidate, with_map);
        // Warning text is a hard exclusion; ordinary scene collisions remain soft costs.
        let cost = (
            priority_overlap,
            outside.saturating_mul(1000),
            ordinary_overlap,
        );
        (candidate, cost)
    };
    for distance in BLOCK_PLACEMENT_BASE_DISTANCES_PX {
        for (dx, dy) in BLOCK_PLACEMENT_DIRECTIONS {
            let (candidate, cost) = score_candidate(dx, dy, distance);
            if best_cost.is_none_or(|best| cost < best) {
                best = candidate;
                best_cost = Some(cost);
            }
        }
    }
    // A clear base placement is unchanged; unresolved text/symbol overlap gets one bounded ring.
    if best_cost.is_some_and(|cost| cost != (0, 0, 0)) {
        for (dx, dy) in BLOCK_PLACEMENT_DIRECTIONS {
            let (candidate, cost) = score_candidate(dx, dy, BLOCK_PLACEMENT_FALLBACK_PX);
            if best_cost.is_none_or(|best| cost < best) {
                best = candidate;
                best_cost = Some(cost);
            }
        }
    }
    best
}

fn block_bounds_in_view(projection: &Projection, bounds: TextBounds) -> bool {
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

/// A block shortened by the placer: the rows kept, and how much of the altitude row (all of it: it
/// has no speed after it).
#[derive(Clone, Copy)]
struct Reduced {
    bounds: TextBounds,
    /// Rows kept, from the first: the callsign, the altitude and the tag line when there is one.
    kept: usize,
    /// Bytes kept of the altitude row: the altitude and its trend or its assigned-altitude form.
    altitude_len: u32,
}

/// The offset of the tag row of a drawn block, if it has one. A one-row block is a tag row or an
/// altitude; in a longer block the first row is a callsign or an altitude, never a tag row.
fn tag_row(list: &DisplayList, group: &BlockGroup) -> Result<Option<usize>, String> {
    let (start, end) = block_group_text_span(group)?;
    let skip = usize::from(end.saturating_sub(start) > 1);
    Ok((start.saturating_add(skip)..end)
        .find(|&row| is_tag_line(text_at(list, row)))
        .map(|row| row - start))
}

/// The block without line 3 (the ID and the speed) and its Mode A line, when it is a full one (a
/// callsign row, then an altitude row, then the tag row when there is one, then more rows). The
/// callsign, the altitude and every doubt tag stay. An altitude-only or symbol-only block has
/// nothing but those, and a full block of no other rows has nothing more to drop, so neither can
/// be shortened.
fn reduced_block(list: &DisplayList, group: &BlockGroup) -> Result<Option<Reduced>, String> {
    let (start, end) = block_group_text_span(group)?;
    let rows = end.saturating_sub(start);
    let altitude_row = text_at(list, start + 1);
    if is_tag_line(altitude_row) {
        return Ok(None);
    }
    let kept = if is_tag_line(text_at(list, start + 2)) {
        3
    } else {
        2
    };
    if rows <= kept {
        return Ok(None);
    }
    let first = text_row_bounds(list, start)?;
    let altitude = text_row_bounds(list, start + 1)?;
    let mut bounds = TextBounds {
        x0: first.x0.min(altitude.x0),
        y0: first.y0.min(altitude.y0),
        x1: first.x1.max(altitude.x1),
        y1: first.y1.max(altitude.y1),
    };
    if kept == 3 {
        let tags = text_row_bounds(list, start + 2)?;
        bounds = TextBounds {
            x0: bounds.x0.min(tags.x0),
            y0: bounds.y0.min(tags.y0),
            x1: bounds.x1.max(tags.x1),
            y1: bounds.y1.max(tags.y1),
        };
    }
    Ok(Some(Reduced {
        bounds,
        kept,
        altitude_len: u32::try_from(altitude_row.len()).map_err(|_| "altitude row is too long")?,
    }))
}

/// Places data blocks in a clear in-view candidate, then tries the renderer's validated first
/// callsign row; if neither fits, only the target symbol remains and the shared strip reports it.
/// Colliding map labels yield. Work is bounded by the profile's track cap and text-row limit.
/// The rows of each block are the ones the traffic build recorded in `spans`, never found again by
/// their position, so two blocks that sit one row pitch apart cannot take each other's rows.
fn collect_block_groups(
    list: &DisplayList,
    projection: &Projection,
    targets: &oa_display::core::traffic::TargetColumns<'_>,
    symbol_only: &[u32],
    spans: &BlockSpans,
) -> Result<Vec<BlockGroup>, String> {
    let mut groups = Vec::with_capacity(targets.addr.len());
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
            taken_by: 0,
        });
    }
    groups.sort_unstable_by_key(|group| group.address);
    Ok(groups)
}

fn refresh_block_groups(
    list: &mut DisplayList,
    groups: &[BlockGroup],
) -> Result<Vec<BlockGroup>, String> {
    let mut refreshed = Vec::with_capacity(groups.len());
    for group in groups {
        let (start, end) = block_group_text_span(group)?;
        if start >= end || end > list.texts.x.len() || end - start > group.original_lengths.len() {
            return Err("cached traffic block span is invalid".into());
        }
        restore_block_group_lengths(list, group, start, end)?;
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
        // The rows' pitch follows the block's text size (14 px at 10 px).
        let pitch = oa_display::core::traffic::block_pitch(
            *list.texts.size.get(start).ok_or("missing block row size")?,
        );
        for row in start..end {
            let offset = i32::try_from(row - start).map_err(|_| "block row offset")?;
            let expected_y = y
                .checked_add(
                    offset
                        .checked_mul(pitch * 16)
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
            ..*group
        });
    }
    Ok(refreshed)
}

fn restore_block_group_lengths(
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

fn map_text_layer(layer: u8) -> bool {
    matches!(layer, LAYER_ARTCC_HIGH | LAYER_TEXT)
}

fn text_row_bounds(list: &DisplayList, row: usize) -> Result<TextBounds, String> {
    text_row_bounds_for(list, row, text_at(list, row))
}

/// The bounds `row` would have if it showed `text` (a shortened form of its own).
fn text_row_bounds_for(list: &DisplayList, row: usize, text: &str) -> Result<TextBounds, String> {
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

#[cfg(test)]
fn collect_map_text_rows(list: &DisplayList) -> Result<Vec<(usize, TextBounds)>, String> {
    let wanted = list
        .texts
        .layer
        .iter()
        .filter(|&&layer| map_text_layer(layer));
    let mut map_rows = Vec::with_capacity(wanted.count());
    fill_map_text_rows(list, &mut map_rows)?;
    Ok(map_rows)
}

/// The map text rows of the list, in the grid's buffer kept from the last pass.
fn take_map_rows(
    list: &DisplayList,
    grid: &mut BlockGrid,
) -> Result<Vec<(usize, TextBounds)>, String> {
    let mut map_rows = std::mem::take(&mut grid.spare_map_rows);
    fill_map_text_rows(list, &mut map_rows)?;
    Ok(map_rows)
}

fn fill_map_text_rows(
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

fn collect_priority_text_bounds(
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
fn footer_stamp_bounds(
    list: &DisplayList,
    projection: &Projection,
    start: usize,
) -> Result<Option<TextBounds>, String> {
    let y = i32::try_from(projection.height)
        .unwrap_or(i32::MAX)
        .saturating_sub(oa_scope_replay::frame::STAMP_FROM_BOTTOM_PX)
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

fn block_candidate_is_safe(
    projection: &Projection,
    bounds: TextBounds,
    scene: &impl BlockObstacles,
) -> bool {
    block_bounds_in_view(projection, bounds) && !scene.blocked(bounds)
}

/// Where one block goes.
#[derive(Clone, Copy)]
enum BlockChoice {
    /// The whole block, at these bounds.
    Whole(TextBounds),
    /// The block without line 3 and its Mode A line.
    Shortened(Reduced),
    /// Nowhere: no row is drawn, and a block that held a tag leaves a dashed outline on its symbol.
    NotPlaced,
}

/// The exhaustive choice of a block's place, as the tests state it.
#[cfg(test)]
fn choose_renderable_block(
    group: &BlockGroup,
    list: &DisplayList,
    projection: &Projection,
    obstacles: BlockPlacementObstacles<'_>,
    symbols: &[(i32, i32)],
    labels: &[(usize, TextBounds)],
) -> Result<BlockChoice, String> {
    let scene = BruteScene {
        obstacles,
        symbols,
        labels,
    };
    place_renderable_block(group, list, projection, &scene, false, None)
}

/// `dead`: every candidate place is taken ([`every_place_is_taken`]), so the search for a clear
/// place is skipped; it would find none.
fn place_renderable_block(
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
    let capped = !block_alerted(list, group);
    if !dead {
        // A place whose leader line crosses no other block or line first, then one that crosses
        // only lines, then any clear one: the nearest place of the strictest kind within reach.
        let previous = scene.previous_place(group.address);
        let by_level = |taken: Option<u64>| {
            let search = ClearSearch {
                taken,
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
        let clear = by_level(taken);
        #[cfg(test)]
        assert_eq!(
            clear,
            by_level(None),
            "the clear place found with a mask differs from the one found without"
        );
        if let Some(full) = clear {
            if block_candidate_is_safe(projection, full, scene) {
                return Ok(BlockChoice::Whole(full));
            }
        }
    }

    let Some(reduced) = reduced_block(list, group)? else {
        return Ok(BlockChoice::NotPlaced);
    };
    let short = place_block_bounds(
        group.center,
        reduced.bounds.x1 - reduced.bounds.x0,
        reduced.bounds.y1 - reduced.bounds.y0,
        scene,
        (true, capped),
        projection,
    );
    if block_candidate_is_safe(projection, short, scene) {
        Ok(BlockChoice::Shortened(Reduced {
            bounds: short,
            ..reduced
        }))
    } else {
        Ok(BlockChoice::NotPlaced)
    }
}

/// The exhaustive scene with the leader lines of the blocks placed so far and the places of last
/// time: every one tested in turn.
#[cfg(test)]
struct LedBruteScene<'a> {
    brute: BruteScene<'a>,
    leaders: &'a [LeaderLine],
    places: &'a [(u32, u8)],
}

#[cfg(test)]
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
#[cfg(test)]
fn choose_block_exhaustively(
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

fn move_block_rows(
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
fn hide_block_rows_from(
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

/// Keeps the altitude row of a shortened block whole and hides the rows after the kept ones.
fn apply_reduced(
    list: &mut DisplayList,
    group: &BlockGroup,
    reduced: Reduced,
) -> Result<(), String> {
    let (start, _) = block_group_text_span(group)?;
    *list
        .texts
        .len
        .get_mut(start + 1)
        .ok_or("missing block text length")? = reduced.altitude_len;
    hide_block_rows_from(list, group, reduced.kept)
}

#[cfg(test)]
fn map_rows_near_block(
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

fn yield_map_labels_in_bounds(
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

/// The yield pass with a buffer of its own, for the tests.
#[cfg(test)]
fn yield_map_labels_unpooled(
    list: &mut DisplayList,
    appended_start: usize,
) -> Result<usize, String> {
    yield_map_labels_against_appended_text(list, appended_start, &mut Vec::new())
}

/// Yield only colliding map rows against newly appended higher-priority text. The appended range
/// is bounded by the marker and status presenters; the full text table is scanned once. The map
/// rows are read into the grid's buffer.
fn yield_map_labels_against_appended_text(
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
fn choose_block(
    group: &BlockGroup,
    list: &DisplayList,
    projection: &Projection,
    scene: &GridScene<'_>,
    dead: bool,
    taken: Option<u64>,
) -> Result<BlockChoice, String> {
    #[cfg(test)]
    if scene.grid.exhaustive {
        return choose_block_exhaustively(group, list, projection, scene);
    }
    place_renderable_block(group, list, projection, scene, dead, taken)
}

/// What one declutter pass lays out and against what.
struct BlockPass<'a> {
    projection: &'a Projection,
    targets: &'a oa_display::core::traffic::TargetColumns<'a>,
    symbol_only: &'a [u32],
    /// Where the traffic build put each target's block rows.
    spans: &'a BlockSpans,
    obstacle_start: Option<usize>,
    /// The text rows `[first, end)` of the coast list and the status area: fixed furniture that a
    /// block keeps clear of, though they share the block layer.
    keep_out: (usize, usize),
}

/// The block rows of a list the old way, by the position a block starts at and the one-row pitch.
/// Right only where no two symbols sit one row pitch apart in a column; the tests use it to show
/// the recorded spans give the same rows on every other scene.
#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
fn spans_by_pitch(
    list: &DisplayList,
    projection: &Projection,
    targets: &oa_display::core::traffic::TargetColumns<'_>,
) -> BlockSpans {
    let mut rows = Vec::with_capacity(targets.addr.len());
    let mut cursor = 0usize;
    for (&lat, &lon) in targets.lat_e7.iter().zip(targets.lon_e7) {
        let center = project(projection, lat, lon).expect("projectable target");
        let (old_x, old_y) = (center.0 + 14 * 16, center.1 - 30 * 16);
        let Some(start) = (cursor..list.texts.x.len()).find(|&row| {
            list.texts.layer.get(row) == Some(&LAYER_BLOCK)
                && list.texts.x.get(row) == Some(&old_x)
                && list.texts.y.get(row) == Some(&old_y)
        }) else {
            rows.push((0, 0));
            continue;
        };
        let mut end = start;
        while end < start + MAX_BLOCK_LINES
            && list.texts.layer.get(end) == Some(&LAYER_BLOCK)
            && list.texts.x.get(end) == Some(&old_x)
            && list.texts.y.get(end) == Some(&(old_y + i32::try_from(end - start).unwrap() * 224))
        {
            end += 1;
        }
        cursor = end;
        rows.push((start, end - start));
    }
    oa_display::core::traffic::block_spans_from_rows(&rows)
}

/// A declutter pass over a list with the exhaustive placement, as the tests call it.
#[cfg(test)]
fn declutter_scope_blocks(
    list: &mut DisplayList,
    projection: &Projection,
    targets: &oa_display::core::traffic::TargetColumns<'_>,
    symbol_only: &[u32],
    cached_groups: &mut Vec<BlockGroup>,
    obstacle_start: Option<usize>,
    counts: &mut BlockCounts,
) -> Result<usize, String> {
    declutter_scope_blocks_keeping_out(
        list,
        projection,
        targets,
        symbol_only,
        cached_groups,
        (obstacle_start, (0, 0)),
        counts,
    )
}

/// [`declutter_scope_blocks`] with the text rows `[first, end)` of the furniture kept clear.
#[cfg(test)]
fn declutter_scope_blocks_keeping_out(
    list: &mut DisplayList,
    projection: &Projection,
    targets: &oa_display::core::traffic::TargetColumns<'_>,
    symbol_only: &[u32],
    cached_groups: &mut Vec<BlockGroup>,
    (obstacle_start, keep_out): (Option<usize>, (usize, usize)),
    counts: &mut BlockCounts,
) -> Result<usize, String> {
    let mut grid = BlockGrid::new(
        targets.addr.len(),
        projection.width,
        projection.height,
        BLOCK_GRID_TEXT_ENTRIES,
    )?;
    let spans = spans_by_pitch(list, projection, targets);
    declutter_blocks(
        list,
        &BlockPass {
            projection,
            targets,
            symbol_only,
            spans: &spans,
            obstacle_start,
            keep_out,
        },
        cached_groups,
        counts,
        &mut grid,
    )
}

/// The places of the block at `index` that the view or a symbol takes, as the last pass left them:
/// kept while the symbols and view are the same (the table was kept) and the block is the same
/// size; `None` when they must be made afresh.
fn carried_place_mask(
    grid: &BlockGrid,
    symbols_kept: bool,
    index: usize,
    group: &BlockGroup,
    scene: &impl BlockObstacles,
    (projection, capped): (&Projection, bool),
) -> Option<u64> {
    let (width, height) = block_size(group);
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
    #[cfg(test)]
    if let Some(taken) = carried {
        assert_eq!(
            taken,
            view_symbol_mask(group.center, (width, height), scene, projection, capped),
            "a kept place mask is not true in this pass"
        );
    }
    #[cfg(not(test))]
    let _ = (scene, projection);
    carried
}

/// The flag for a block whose places are tested afresh (`taken_by` as [`BlockGroup`] keeps it:
/// the placed count the block was found taken after, plus one, or zero) and the places the view or
/// a symbol takes, from `carried` or made now.
fn fresh_taken_flag(
    carried: Option<u64>,
    group: &BlockGroup,
    placed: usize,
    scene: &impl BlockObstacles,
    (projection, capped): (&Projection, bool),
) -> (u16, u64) {
    let (width, height) = block_size(group);
    let taken = carried.unwrap_or_else(|| {
        view_symbol_mask(group.center, (width, height), scene, projection, capped)
    });
    let all_taken = every_place_is_taken_given(taken, group.center, width, height, scene);
    #[cfg(test)]
    assert_eq!(
        all_taken,
        every_place_is_taken(group.center, (width, height), scene, (projection, capped)),
        "the places taken by a mask differ from the places taken"
    );
    let flag = if all_taken {
        u16::try_from(placed + 1).unwrap_or(0)
    } else {
        0
    };
    (flag, taken)
}

fn block_size(group: &BlockGroup) -> (i32, i32) {
    (
        group.original.x1 - group.original.x0,
        group.original.y1 - group.original.y0,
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

/// The pass's leader line rows and whether they are made yet. The buffers are the grid's, kept from
/// frame to frame, so a pass that joins or parks a leader line allocates nothing. `pushed` holds
/// the lines an earlier pass of the frame drew for blocks that had none, which the traffic build's
/// record does not know: the next pass of the frame finds them there.
#[derive(Default)]
struct LeaderRows {
    rows: Vec<(u32, u32)>,
    pushed: Vec<(u32, u32)>,
    made: bool,
}

impl LeaderRows {
    /// The rows of a pass; those an earlier pass pushed are kept unless this is the first of the frame.
    fn from_spare(grid: &mut BlockGrid, first_of_frame: bool) -> Self {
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
    fn keep(&mut self, grid: &mut BlockGrid) {
        grid.spare_leaders = std::mem::take(&mut self.rows);
        grid.pushed_leaders = std::mem::take(&mut self.pushed);
    }

    fn table(&mut self, pass: &BlockPass<'_>) -> &Vec<(u32, u32)> {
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
    fn push(&mut self, start: u32, line: usize) {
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
pub(crate) const MAX_LEADER_PX: i32 = 160;

/// Where the line of a block the declutter hid is parked: off the frame, where nothing is drawn.
const PARKED_LINE: (i32, i32) = (-16 * 16, -16 * 16);

/// Whether the place of a block `distance` px from the symbol in the direction `(dx, dy)` lies
/// within [`MAX_LEADER_PX`] of the symbol, measured to the nearest point of its box. That point is
/// `distance` px away along each axis the direction has, so the 160 px places are in reach only
/// straight out, and their diagonals (226 px) and the outer ring (320 px and more) are not.
fn place_in_reach(dx: i32, dy: i32, distance: i32) -> bool {
    oa_display::core::block_places::place_in_reach((dx, dy), distance)
}
const _: () = assert!(MAX_LEADER_PX == oa_display::core::block_places::LEADER_CAP_PX);

/// Whether the block of `group` has alert tags (`CA`, `LA`, `ALT` or `RTE`, in the alert colour) in
/// its first row.
fn block_alerted(list: &DisplayList, group: &BlockGroup) -> bool {
    let row = group.start as usize;
    list.texts.colour.get(row) == Some(&oa_display::core::palette::ALERT)
        && oa_display::core::traffic::is_alert_tag_line(text_at(list, row))
}

/// Whether a placed block differs from the one drawn: it is in another place, or it was shortened
/// and so keeps its place but loses rows, its box ending nearer the symbol.
fn block_changed(choice: &BlockChoice, chosen: TextBounds, drawn: TextBounds) -> bool {
    chosen != drawn || matches!(choice, BlockChoice::Shortened(_))
}

/// Takes the leader line of a block the declutter hid off the frame, so that no line leads to
/// nothing.
fn park_leader(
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
const LEADER_END_REACH_PX: f64 = 8.0;

/// After a block moved or lost rows, or when its leader line does not end at it, runs its leader
/// line from the symbol to the block: it starts at the
/// leader's start distance from the symbol centre on the way to the nearest point of the block's
/// box and ends there. A block within that distance of its symbol needs no line, so the line is
/// drawn at that point with no length. A block the traffic build drew with no leader line (it sat on
/// its symbol) is given one when it moves away, unless an earlier pass of the frame already did.
fn reattach_leader(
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
fn join_tag_only_blocks(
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
fn join_unled_block(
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
fn place_number(center: (i32, i32), chosen: TextBounds) -> u8 {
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
fn list_block_obstacles(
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
fn leave_block_unplaced(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    group: &BlockGroup,
    (counts, leaders): (&mut BlockCounts, &mut LeaderRows),
) -> Result<(), String> {
    if tag_row(list, group)?.is_some() || block_alerted(list, group) {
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
fn list_leader_line(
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

fn declutter_blocks(
    list: &mut DisplayList,
    pass: &BlockPass<'_>,
    cached_groups: &mut Vec<BlockGroup>,
    counts: &mut BlockCounts,
    grid: &mut BlockGrid,
) -> Result<usize, String> {
    let projection = pass.projection;
    let groups = if cached_groups.is_empty() {
        collect_block_groups(list, projection, pass.targets, pass.symbol_only, pass.spans)?
    } else {
        refresh_block_groups(list, cached_groups)?
    };
    #[cfg(test)]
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
    let mut updated_groups = Vec::with_capacity(groups.len());
    let mut yielded = 0usize;
    let mut leaders = LeaderRows::from_spare(grid, cached_groups.is_empty());
    begin_counts(counts, grid);
    #[cfg(test)]
    let mut grid_dead_reused = 0usize;
    for (index, group) in groups.into_iter().enumerate() {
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
                #[cfg(test)]
                centers: &symbols,
            };
            // Whether every place of the block is taken: kept from the last pass while its
            // symbols and view are these (the table was kept) and the blocks that took the
            // places are placed again, which is when this pass's first `taken_by - 1` placed
            // blocks are the last pass's; worked out afresh otherwise.
            let kept_for = usize::from(group.taken_by).checked_sub(1);
            if let Some(m) = kept_for {
                pass_counts.flagged_before += 1;
                pass_counts.flag_lost_to_placed += u32::from(symbols_kept && agree < m);
            }
            let capped = !block_alerted(list, &group);
            let carried = carried_place_mask(
                grid,
                symbols_kept,
                index,
                &group,
                &scene,
                (projection, capped),
            );
            let (dead, flag, taken_places) = if symbols_kept && kept_for.is_some_and(|m| agree >= m)
            {
                #[cfg(test)]
                {
                    grid_dead_reused += usize::from(!scene.grid.no_dead_skip);
                }
                pass_counts.skipped_by_kept_flag += 1;
                (true, group.taken_by, carried)
            } else {
                let taken_clock = stage_clock::clock();
                let (flag, taken) =
                    fresh_taken_flag(carried, &group, placed.len(), &scene, (projection, capped));
                pass_counts.taken_ns += stage_clock::since_ns(taken_clock);
                pass_counts.taken_afresh += u32::from(flag != 0);
                (flag != 0, flag, Some(taken))
            };
            masks.push(PlaceMask::of(taken_places, block_size(&group)));
            #[cfg(test)]
            let dead = dead && !scene.grid.no_dead_skip;
            taken_by = flag;
            let choose_clock = stage_clock::clock();
            let chosen = choose_block(&group, list, projection, &scene, dead, taken_places)?;
            pass_counts.choose_ns += stage_clock::since_ns(choose_clock);
            pass_counts.add_probes(scene.probes.get());
            chosen
        };
        let updated = match choice {
            BlockChoice::Whole(chosen) | BlockChoice::Shortened(Reduced { bounds: chosen, .. }) => {
                move_block_rows(list, &group, chosen)?;
                let (start, end) = block_group_text_span(&group)?;
                let mut shown_end = end;
                if let BlockChoice::Shortened(reduced) = choice {
                    apply_reduced(list, &group, reduced)?;
                    shown_end = start + reduced.kept;
                    counts.decluttered = counts
                        .decluttered
                        .checked_add(1)
                        .ok_or("shortened data block count overflow")?;
                }
                let bounds = block_bounds(list, start, shown_end)?;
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
            taken_by,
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
    *cached_groups = updated_groups;
    grid.spare_placed = std::mem::replace(&mut grid.prev_placed, placed);
    grid.spare_masks = std::mem::replace(&mut grid.prev_masks, masks);
    pass_counts.groups = u32::try_from(updated_groups_len).unwrap_or(u32::MAX);
    pass_counts.pass_ns = stage_clock::since_ns(pass_clock);
    stage_clock::count_pass(pass_counts);
    #[cfg(test)]
    {
        grid.dead_skipped += grid_dead_reused;
    }
    Ok(yielded)
}

pub(crate) fn feed_statuses_with_track_period(
    s: &Surveillance,
    time_ns: i64,
    track_health_period_ns: i64,
) -> Result<Vec<FeedStatus>, String> {
    if track_health_period_ns <= 0 {
        return Err("TRACK health period must be positive".into());
    }
    let slow_after_ns = track_health_period_ns
        .checked_mul(2)
        .ok_or("TRACK slow-health threshold overflow")?;
    let lost_after_ns = track_health_period_ns
        .checked_mul(5)
        .ok_or("TRACK lost-health threshold overflow")?;
    // Room for the registration notices of a fusing session too, so the list is one allocation.
    let mut feeds = Vec::with_capacity(if s.fusion.is_some() {
        oa_display::core::safety::MAX_FEEDS
    } else {
        FEED_NAMES.len()
    });
    for (i, &name) in FEED_NAMES.iter().enumerate() {
        let (slow_threshold_ns, lost_threshold_ns) = if i == 0 {
            (slow_after_ns, lost_after_ns)
        } else {
            (2 * SECOND_NS, 5 * SECOND_NS)
        };
        let seen = if i == 0 {
            s.track_measurement_seen_ns.or_else(|| {
                if s.track_down {
                    s.seen.first().copied().flatten()
                } else {
                    None
                }
            })
        } else {
            required(&s.seen, i)?
        };
        let down = if i == 0 {
            s.track_down
        } else {
            required(&s.down, i)?
        };
        let state = match seen {
            None => FeedState::NoMessageSeen,
            Some(at) => {
                let age = time_ns.checked_sub(at).ok_or("feed age overflow")?;
                if age < 0 {
                    return Err("feed age is negative".into());
                }
                let age_ms = u32::try_from(age / 1_000_000)
                    .map_err(|_| "feed age exceeds research envelope")?;
                if down || age >= lost_threshold_ns {
                    FeedState::Lost { age_ms }
                } else if age >= slow_threshold_ns {
                    FeedState::Slow { age_ms }
                } else {
                    FeedState::Live
                }
            }
        };
        feeds.push(FeedStatus { name, state });
    }
    if let Some(radar) = &s.fusion {
        // The scope draws at most `MAX_FEEDS` feed lines; the notices take the room the five
        // feeds leave (suspect radars first). When there are more notices than room the last
        // line counts the radars it leaves out, so none is dropped without a count (OA-DSP-144).
        let room = oa_display::core::safety::MAX_FEEDS.saturating_sub(feeds.len());
        let count = radar.notice_count();
        if count <= room {
            radar.push_notices(&mut feeds, room);
        } else if room > 0 {
            radar.push_notices(&mut feeds, room - 1);
            feeds.push(FeedStatus {
                name: *b"REG\0\0\0\0\0",
                state: FeedState::RegistrationMore {
                    radars: (count - (room - 1)) as u64,
                },
            });
        }
    }
    Ok(feeds)
}

/// Pixels are borrowed only while the completed immutable frame is being published by the shell.
pub fn surveillance_pixels(s: &Surveillance) -> Result<&[u8], String> {
    if !s.profile.render_scope || s.frames == 0 || s.failed || !s.completed {
        return Err("no publishable pixels for an incomplete or failed frame".into());
    }
    Ok(&s.scope.buf)
}

/// The rows the last scope frame was built from, for a picture drawn beside it for images only.
pub(crate) fn surveillance_scope_rows(s: &Surveillance) -> &RowStore {
    &s.scope_rows
}

pub fn surveillance_frame_spec(s: &Surveillance) -> Result<oa_display::raster::FrameSpec, String> {
    if !s.profile.render_scope {
        return Err("frame geometry is unavailable when raster rendering is disabled".into());
    }
    let spec = s.scope.spec;
    if spec.width != s.profile.frame_width || spec.height != s.profile.frame_height {
        return Err("raster geometry differs from the selected profile".into());
    }
    Ok(spec)
}

/// Applies one controller-tool entry. A trail length is applied to the scope's own history
/// settings, from the next frame; the other tools draw with the next control presentation.
pub fn surveillance_ctl_apply(
    s: &mut Surveillance,
    cmd: oa_display::core::ctl_tools::CtlCommand,
) -> Result<(), &'static str> {
    oa_display::core::ctl_tools::ctl_apply(&mut s.ctl, cmd)?;
    if let oa_display::core::ctl_tools::CtlCommand::Trail(n) = cmd {
        s.scope.cfg.style.trail_n = n;
        s.scope.cfg.convert.trail_n = n;
    }
    Ok(())
}

/// True when a tool entry names a target that is not on the scope this frame.
pub fn surveillance_ctl_off_scope(
    s: &Surveillance,
    cmd: oa_display::core::ctl_tools::CtlCommand,
) -> bool {
    oa_display::core::ctl_tools::ctl_target_off_scope(cmd, &targets_columns(&s.scope.set))
}

/// The history length now in force for the scope's dots.
pub fn surveillance_trail_n(s: &Surveillance) -> (u8, u8) {
    (s.scope.cfg.style.trail_n, s.scope.cfg.convert.trail_n)
}

/// The sectors under quick look (at most `MAX_QUICK`).
pub fn surveillance_ctl_quick(s: &Surveillance) -> Vec<[u8; 8]> {
    oa_display::core::ctl_tools::ctl_quick(&s.ctl).to_vec()
}

/// Replace control primitives while retaining the exact observed/safety/map base. Input editing
/// cannot accumulate old labels or consume another surveillance epoch (offline shell, C6/C7).
pub fn surveillance_present_controls(
    s: &mut Surveillance,
    interaction: &oa_display::interaction::InteractionState,
    console: &str,
) -> Result<[u8; 32], String> {
    surveillance_present_controls_inner(
        s,
        interaction,
        oa_display::core::status_strip::regional_operator_mode_label(
            oa_display::core::status_strip::RegionalOperatorMode::Surveillance,
        ),
        console,
        None,
    )
    .map(|(digest, _)| digest)
}

/// Set the conflict probe's state the next presentation puts on the safety banner (pairs left
/// unevaluated, special-use volumes not loaded). Not a frame; the next presentation draws it.
/// Leaves the raster, the brightness and the digest of the next frame finish to the controls
/// redraw that follows it (the runtime's step), or takes that back. Only the runtime sets this,
/// around its own finish call, and clears it after.
pub(crate) fn surveillance_defer_raster_to_controls(s: &mut Surveillance, defer: bool) {
    s.defer_raster_to_controls = defer;
}

/// Gives the 3 NM mode the radar plots admitted since the last call and each radar's feed state at
/// `now_ns`; `sites` is read once, with the first call that has any. Not a frame: the next frame's
/// classification reads it.
pub(crate) fn surveillance_set_radar(
    s: &mut Surveillance,
    sites: Option<&crate::radar_input::RadarSites>,
    reports: &[crate::radar_input::RadarReport],
    feeds: &[crate::radar_input::SensorFeed],
    now_ns: i64,
) {
    if let Some(sites) = sites {
        if !s.separation.has_sites() {
            s.separation.set_sites(sites);
        }
    }
    s.separation.note(reports, feeds, now_ns);
}

/// Plots of addresses the 3 NM mode's record had no room for, the session total.
pub(crate) fn surveillance_radar_unrecorded(s: &Surveillance) -> u64 {
    s.separation.unrecorded()
}

pub(crate) fn surveillance_set_probe_banner(
    s: &mut Surveillance,
    banner: oa_display::core::safety::ProbeBanner,
) {
    s.probe_banner = banner;
}

pub(crate) fn surveillance_present_controls_with_mode(
    s: &mut Surveillance,
    interaction: &oa_display::interaction::InteractionState,
    mode: &str,
    console: &str,
) -> Result<[u8; 32], String> {
    surveillance_present_controls_inner(s, interaction, mode, console, None)
        .map(|(digest, _)| digest)
}

pub(crate) fn surveillance_present_controls_with_final_monitor_budget(
    s: &mut Surveillance,
    interaction: &oa_display::interaction::InteractionState,
    mode: &str,
    console: &str,
    markers: &[oa_display::core::alert_markers::FinalMonitorMarker],
    degraded: bool,
    marker_budget: usize,
) -> Result<([u8; 32], oa_display::core::alert_markers::MarkerStats), String> {
    let (digest, stats) = surveillance_present_controls_inner(
        s,
        interaction,
        mode,
        console,
        Some((markers, degraded, marker_budget)),
    )?;
    Ok((
        digest,
        stats.ok_or("final-monitor presentation statistics are unavailable")?,
    ))
}

/// The 3 NM ring of the selected aircraft, only where 3 NM separation applies to it: inside a 3 NM
/// area and eligible (OA-DSP-140). An aircraft marked ISR has no ring, the strip says so.
fn append_selected_ring(
    s: &mut Surveillance,
    interaction: &oa_display::interaction::InteractionState,
) -> Result<(), String> {
    if let Some(address) = oa_display::core::interaction::selected_address(interaction) {
        if s.separation.is_eligible(address) {
            oa_display::core::ctl_tools::append_halo(
                &mut s.scope.list,
                &s.scope.view.proj,
                &targets_columns(&s.scope.set),
                address,
                RING_TENTHS_NM,
            )
            .map_err(err)?;
        }
    }
    Ok(())
}

fn surveillance_present_controls_inner(
    s: &mut Surveillance,
    interaction: &oa_display::interaction::InteractionState,
    mode: &str,
    console: &str,
    final_monitor: Option<(
        &[oa_display::core::alert_markers::FinalMonitorMarker],
        bool,
        usize,
    )>,
) -> Result<
    (
        [u8; 32],
        Option<oa_display::core::alert_markers::MarkerStats>,
    ),
    String,
> {
    if !s.profile.render_scope {
        return Err("analysis-only profile does not produce a rendered control frame".into());
    }
    if s.failed || !s.completed || s.frames == 0 {
        return Err("control overlay requires a completed frame".into());
    }
    let status_plan = regional_status_plan_for(&s.sizes)?;
    let operator_width = status_plan
        .minimum_width_for_operator_rows(mode, console)
        .map_err(err)?;
    if s.scope.spec.width < operator_width {
        return Err(format!(
            "rendered alert/operator rows require width {operator_width} px; profile width is {}",
            s.scope.spec.width
        ));
    }
    if s.presentation_updates >= s.profile.max_presentation_updates {
        return Err("regional presentation update budget exhausted".into());
    }
    let base = match s.overlay_base {
        Some(base) => base,
        None => capture_overlay_base(&s.scope.list)?,
    };
    let list = &mut s.scope.list;
    if !overlay_base_valid(list, base) {
        return Err("control overlay base is inconsistent".into());
    }
    s.failed = true;
    s.presentation_updates += 1;
    truncate_to_overlay_base(list, base);
    s.overlay_base = Some(base);
    let rows_mark = stage_clock::enter(Stage::ControlsRows);
    oa_display::interaction::present_interaction(
        interaction,
        &mut s.scope.list,
        &s.scope.view.proj,
    )
    .map_err(err)?;
    if !oa_display::core::ctl_tools::ctl_is_empty(&s.ctl) {
        oa_display::core::ctl_tools::append_ctl_tools(
            &mut s.scope.list,
            &s.scope.view.proj,
            &targets_columns(&s.scope.set),
            &s.ctl,
        )
        .map_err(err)?;
    }
    append_selected_ring(s, interaction)?;
    oa_display::core::status_strip::append_regional_operator_rows(
        &mut s.scope.list,
        &status_plan,
        mode,
        console,
    )
    .map_err(err)?;
    // The selected flight's ownership line, from the authoritative record. A line that does not
    // fit, or whose identifiers the display cannot draw, is left out and counted, never an error.
    s.ownership_clipped = false;
    if let Some(status) = s.ownership {
        match ownership_line_fits_with(&s.scope.view.proj, &status, &s.sizes) {
            Ok(true) => {
                build_ownership_line_with(&mut s.scope.list, &s.scope.view.proj, &status, &s.sizes)
                    .map_err(err)?;
            }
            Ok(false) => s.ownership_clipped = true,
            Err(_) => {}
        }
    }
    // Losing the track feed withholds the scope; say so at a size the controller cannot miss.
    if mode
        == oa_display::core::status_strip::regional_operator_mode_label(
            oa_display::core::status_strip::RegionalOperatorMode::SurveillanceLost,
        )
    {
        append_lost_notice(
            &mut s.scope.list,
            &s.scope.view.proj,
            &s.sizes,
            s.scope.furniture_rows,
        )?;
    }
    // Appended after the frame's priority-text start, so the final-monitor heading, markers and
    // labels are obstacles to the data blocks placed below, as every other alert text is.
    let final_monitor_stats = if let Some((markers, degraded, marker_budget)) = final_monitor {
        Some(
            oa_display::core::alert_markers::append_final_monitor_frame_with_budget_with(
                &mut s.scope.list,
                &s.scope.view.proj,
                markers,
                degraded,
                marker_budget,
                &s.sizes,
            )
            .map_err(err)?,
        )
    } else {
        None
    };
    stage_clock::leave(rows_mark);
    let priority_text_start = s
        .priority_text_start
        .ok_or("missing priority text start for rendered frame")?;
    let mut counts = BlockCounts::default();
    let controls_declutter_mark = stage_clock::enter(Stage::DeclutterControls);
    let traffic_yielded = declutter_blocks(
        &mut s.scope.list,
        &BlockPass {
            projection: &s.scope.view.proj,
            targets: &targets_columns(&s.scope.set),
            symbol_only: &s.symbol_only_targets,
            spans: &s.scope.spans,
            obstacle_start: Some(priority_text_start),
            keep_out: s.scope.furniture_rows,
        },
        &mut s.traffic_blocks,
        &mut counts,
        &mut s.block_grid,
    );
    stage_clock::leave(controls_declutter_mark);
    let traffic_yielded = traffic_yielded?;
    s.data_blocks_not_placed = counts.not_placed;
    s.data_blocks_decluttered = counts.decluttered;
    let tail_mark = stage_clock::enter(Stage::ControlsTail);
    append_unplaced_marks(&mut s.scope.list, &counts)?;
    keep_marks(&mut counts, &mut s.block_grid);
    let newly_yielded = yield_map_labels_against_appended_text(
        &mut s.scope.list,
        priority_text_start,
        &mut s.block_grid.spare_map_rows,
    )?;
    s.map_labels_yielded = s
        .map_labels_yielded
        .checked_add(traffic_yielded)
        .and_then(|count| count.checked_add(newly_yielded))
        .ok_or("map label yield count overflow")?;
    #[cfg(test)]
    force_data_blocks(s);
    append_sua_outlines(s)?;
    append_crda_ghosts(s)?;
    append_wake_cues(s)?;
    append_data_block_notice(s)?;
    stage_clock::leave(tail_mark);
    let controls_raster_mark = stage_clock::enter(Stage::RasterControls);
    let rastered = raster_incremental(s);
    stage_clock::leave(controls_raster_mark);
    rastered?;
    let controls_digest_mark = stage_clock::enter(Stage::DigestControls);
    let digest = digest_incremental(s);
    stage_clock::leave(controls_digest_mark);
    let digest = digest?;
    s.failed = false;
    Ok((digest, final_monitor_stats))
}

/// Draws the `SURVEILLANCE LOST` notice, the word with its step line directly under it, centred in
/// the scope, or, when the rows of an alert list, the coast list or the status area (`furniture`,
/// the text rows those two took) stand where either line would be drawn, the whole unit below the
/// lowest of those rows, and again below any row it then reaches. A row is covered when the ink of
/// the row and of a line overlap, the ink being the padded bounds less their 2 px margin; the padded
/// bounds may touch or overlap where the ink does not. The rows never move. Where the frame has no
/// room below them the notice stays centred, over the rows: it's never left out and the frame is
/// never refused for it (`furniture_fits` keeps the room).
fn append_lost_notice(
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

/// Sets the position profile of a session before its first frame: every row is drawn at the
/// sizes the profile gives, the data blocks at the size it needs, the frame is held against them
/// (a row that does not fit refuses it, naming the row and the largest size that would), and the
/// brightness is the profile's when it gives one. Refused, with nothing changed, after the first
/// frame (a running session never stops for a size and never changes it), or when a value is out
/// of range or the frame cannot hold the rows. OA-DSP-127.
pub fn surveillance_set_position(
    s: &mut Surveillance,
    settings: &oa_scope_replay::position::PositionSettings,
) -> Result<(), String> {
    use oa_scope_replay::position::{check_position_fit, position_sizes, position_style};
    if s.frames != 0 || s.presentation_updates != 0 {
        return Err("position profile refused: the session has already drawn a frame".into());
    }
    let sizes = position_sizes(settings)?;
    let style = position_style(settings, s.scope.cfg.style)?;
    let plan = regional_status_plan_for(&sizes)?;
    if s.profile.render_scope {
        let strip = oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: s.profile.max_tracks,
            msaw_marker_budget: None,
            final_monitor_marker_budget: None,
        };
        check_position_fit(&sizes, strip, s.profile.frame_width, s.profile.frame_height)?;
    }
    let inset = plan.top_inset_px();
    let layout = furniture_layout_with(inset, &sizes);
    if s.profile.furniture {
        furniture_fits(
            layout,
            s.profile.max_tracks,
            s.profile.frame_width,
            s.profile.frame_height,
        )?;
    }
    if s.profile.render_scope {
        oa_scope_replay::frame::replay_set_position(
            &mut s.scope,
            sizes,
            style,
            scope_top_inset_px(&sizes, s.profile.frame_height)?,
        )
        .map_err(err)?;
        if s.profile.furniture {
            s.scope.furniture_tops_px = Some((layout.coast_top_px, layout.status_top_px));
        }
    }
    s.sizes = sizes;
    s.profile.brightness_pct = settings.brightness_pct;
    Ok(())
}

/// The scope settings a controller may keep, as the session has them now (OA-FLT-066).
pub(crate) fn surveillance_current_preferences(s: &Surveillance) -> crate::signin::Preferences {
    let proj = &s.scope.view.proj;
    crate::signin::Preferences {
        brightness_pct: s.profile.brightness_pct,
        profile: s.profile.pitch_um.zip(s.profile.distance_mm),
        range_nm: Some(oa_ieee::round(proj.range_nm).clamp(1.0, f64::from(u16::MAX)) as u16),
        centre: Some((proj.centre_lat_e7, proj.centre_lon_e7)),
    }
}

/// Gives the session a brightness while it runs: the next frame is drawn at it. Refused, with
/// nothing changed, when the display would refuse the value.
pub(crate) fn surveillance_set_brightness(
    s: &mut Surveillance,
    brightness_pct: Option<u8>,
) -> Result<(), String> {
    if let Some(percent) = brightness_pct {
        oa_display::core::profile::brightness_new(percent)
            .map_err(|e| format!("brightness refused: {e:?}"))?;
    }
    s.profile.brightness_pct = brightness_pct;
    Ok(())
}

/// The view the scope draws now: the centre as latitude and longitude in 1e-7 degrees, and the
/// range in nautical miles.
pub(crate) fn surveillance_view(s: &Surveillance) -> (i32, i32, f64) {
    let proj = &s.scope.view.proj;
    (proj.centre_lat_e7, proj.centre_lon_e7, proj.range_nm)
}

/// Gives the scope a new centre and range between two frames. Every layer is built from the view
/// at the next frame (the map, targets, blocks, leader lines, alert marks and tools), the lists
/// stand where they stood, and the cached background is redrawn because its key holds the view.
/// Refused, with nothing changed, when the display cannot make the view.
pub(crate) fn surveillance_set_view(
    s: &mut Surveillance,
    centre_lat_e7: i32,
    centre_lon_e7: i32,
    range_nm: f64,
) -> Result<(), String> {
    oa_scope_replay::frame::replay_set_view(&mut s.scope, centre_lat_e7, centre_lon_e7, range_nm)
        .map_err(err)?;
    if s.profile.fixes_to_view_range {
        s.scope.view.fix_max_nm = s.scope.view.proj.range_nm;
    }
    Ok(())
}

/// The position of the fix, navaid or airport the adaptation names `ident`, as an error naming why
/// when it gives none.
pub(crate) fn surveillance_fix_position(
    s: &Surveillance,
    ident: &str,
) -> Result<(i32, i32), String> {
    use oa_scope_replay::frame::FixError;
    oa_scope_replay::frame::replay_fix_position(&s.scope, ident).map_err(|why| match why {
        FixError::Unknown => format!("{ident} is not a point of the adaptation"),
        FixError::Ambiguous(places) => {
            format!("{ident} names {places} different points of the adaptation")
        }
    })
}

/// The centre `north_cnm` and `east_cnm` hundredths of a nautical mile from the scope's centre.
pub(crate) fn surveillance_offset_centre(
    s: &Surveillance,
    north_cnm: i32,
    east_cnm: i32,
) -> Result<(i32, i32), String> {
    oa_scope_replay::frame::replay_offset_centre(&s.scope, north_cnm, east_cnm)
        .ok_or_else(|| "the offset leaves the map".to_owned())
}

/// Checks a viewing profile switch: the values are the display's, and every row of the scope
/// follows a profile (see `PROFILE_ROWS`). The reason, when it cannot be taken.
pub(crate) fn surveillance_check_profile(
    s: &Surveillance,
    pitch_um: u16,
    distance_mm: u16,
) -> Result<(), String> {
    let profile = SurveillanceProfile {
        pitch_um: Some(pitch_um),
        distance_mm: Some(distance_mm),
        ..s.profile
    };
    traffic_style_for(profile)?;
    refuse_unsupported_viewing_profile(&profile)
}

/// Switches the viewing profile between two frames: the data blocks follow it from the next frame.
/// Refused as [`surveillance_check_profile`] does, with nothing changed.
pub(crate) fn surveillance_set_profile(
    s: &mut Surveillance,
    pitch_um: u16,
    distance_mm: u16,
) -> Result<(), String> {
    surveillance_check_profile(s, pitch_um, distance_mm)?;
    let profile = SurveillanceProfile {
        pitch_um: Some(pitch_um),
        distance_mm: Some(distance_mm),
        ..s.profile
    };
    s.scope.cfg.style = traffic_style_for(profile)?;
    s.profile = profile;
    Ok(())
}

/// What a view command comes to on the scope as it is: the range and centre to give it, or the
/// reason it cannot be taken. Nothing changes; the view the display would make is checked here,
/// so the change that follows the audit record cannot be refused.
pub(crate) fn surveillance_resolve_view(
    s: &Surveillance,
    request: &crate::liveview::ViewRequest,
) -> Result<crate::liveview::Resolved, String> {
    use crate::liveview::{check_offset, check_range, step_range, Resolved, ViewRequest};
    let (lat_now, lon_now, range_now) = surveillance_view(s);
    let mut resolved = Resolved {
        range_nm: None,
        centre: None,
        profile: None,
    };
    match *request {
        ViewRequest::Range { nm } => resolved.range_nm = Some(f64::from(check_range(nm)?)),
        ViewRequest::RangeStep { inward } => {
            resolved.range_nm = Some(f64::from(step_range(range_now, inward)?))
        }
        ViewRequest::Centre { lat_e7, lon_e7 } => resolved.centre = Some((lat_e7, lon_e7)),
        ViewRequest::CentreFix { ident } => {
            let name = crate::sectors::name_text(&ident);
            resolved.centre = Some(surveillance_fix_position(s, &name)?);
        }
        ViewRequest::CentreBy {
            north_cnm,
            east_cnm,
        } => {
            check_offset(north_cnm, east_cnm)?;
            resolved.centre = Some(surveillance_offset_centre(s, north_cnm, east_cnm)?);
        }
        ViewRequest::Profile {
            pitch_um,
            distance_mm,
        } => {
            surveillance_check_profile(s, pitch_um, distance_mm)?;
            resolved.profile = Some((pitch_um, distance_mm));
        }
    }
    if resolved.profile.is_none() {
        let (lat, lon) = resolved.centre.unwrap_or((lat_now, lon_now));
        let range = resolved.range_nm.unwrap_or(range_now);
        let proj = &s.scope.view.proj;
        oa_display::core::project::projection_new(
            lat,
            lon,
            range,
            proj.width,
            proj.height,
            proj.top_inset,
        )
        .map_err(|e| format!("the display refuses that view: {e:?}"))?;
    }
    Ok(resolved)
}

/// Whether the scope can switch its viewing profile: every text row follows one.
pub(crate) fn surveillance_profile_live() -> bool {
    rows_not_following_profile().is_empty()
}

/// Sets the ownership line the next control redraw draws; none removes it.
pub(crate) fn surveillance_set_ownership(s: &mut Surveillance, ownership: Option<OwnershipLine>) {
    s.ownership = ownership;
}

/// Test view of layer 13: the ownership line's ink box and those of every other text on it, as
/// `[x0, y0, x1, y1]` (the renderer's conservative text bounds less their two-pixel margin).
#[cfg(test)]
pub(crate) fn surveillance_layer_ink_for_test(
    s: &Surveillance,
) -> (Option<[i32; 4]>, Vec<[i32; 4]>) {
    let list = &s.scope.list;
    let mut line = None;
    let mut others = Vec::new();
    for (row, &layer) in list.texts.layer.iter().enumerate() {
        if layer != oa_display::core::ownership::LAYER_OWNERSHIP {
            continue;
        }
        let text = text_at(list, row);
        let (Some(&x), Some(&y), Some(&size), Some(&align)) = (
            list.texts.x.get(row),
            list.texts.y.get(row),
            list.texts.size.get(row),
            list.texts.align.get(row),
        ) else {
            continue;
        };
        let bounds = oa_display::core::font::text_block_bounds_px(
            (x, y),
            size,
            align,
            text.chars().count(),
            1,
            0,
        );
        let ink = [bounds.x0 + 2, bounds.y0 + 2, bounds.x1 - 2, bounds.y1 - 2];
        if text.starts_with("FLIGHT ") {
            line = Some(ink);
        } else {
            others.push(ink);
        }
    }
    (line, others)
}

/// Test view of the control frame: the ownership line's text, and whether one was left out.
#[cfg(test)]
pub(crate) fn surveillance_ownership_line_for_test(s: &Surveillance) -> (Option<String>, bool) {
    let list = &s.scope.list;
    // The selection marker shares the layer; the status line is the one that begins `FLIGHT `.
    let line = list
        .texts
        .layer
        .iter()
        .enumerate()
        .filter(|&(_, &layer)| layer == oa_display::core::ownership::LAYER_OWNERSHIP)
        .map(|(row, _)| text_at(list, row))
        .find(|text| text.starts_with("FLIGHT "))
        .map(str::to_owned);
    (line, s.ownership_clipped)
}

fn truncate_to_overlay_base(list: &mut DisplayList, base: OverlayBase) {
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

/// Test-only: append MSAW alert markers to the completed overlay base, as the provider's own
/// markers are (after the priority-text start), so later control redraws keep them as obstacles.
#[cfg(test)]
pub(crate) fn inject_msaw_markers_for_test(
    s: &mut Surveillance,
    markers: &[oa_display::core::alert_markers::AlertMarker],
) -> Result<oa_display::core::alert_markers::MarkerStats, String> {
    let base = s
        .overlay_base
        .ok_or("no completed overlay base to extend")?;
    truncate_to_overlay_base(&mut s.scope.list, base);
    let stats = oa_display::core::alert_markers::append_alert_markers_with_doubt(
        &mut s.scope.list,
        &s.scope.view.proj,
        markers,
        &vec![false; markers.len()],
        markers.len(),
        oa_display::core::alert_markers::ProducerRefusalCounts::default(),
    )
    .map_err(err)?;
    s.overlay_base = Some(capture_overlay_base(&s.scope.list)?);
    Ok(stats)
}

fn capture_overlay_base(list: &DisplayList) -> Result<OverlayBase, String> {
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

fn overlay_base_valid(list: &DisplayList, base: OverlayBase) -> bool {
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

fn display_list_columns_consistent(list: &DisplayList) -> bool {
    fn equal(values: &[usize]) -> bool {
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

/// Test-only: replaces the age at which a measurement is marked old (OA-DSP-099); `i64::MAX`
/// means the mark can never fire. Not a preset field.
#[cfg(test)]
pub(crate) fn surveillance_set_meas_old_ns_for_test(s: &mut Surveillance, meas_old_ns: i64) {
    s.scope.cfg.convert.meas_old_ns = meas_old_ns;
}

/// Test-only: the conflict-alert net's state at `now_ns`, as text.
#[cfg(test)]
pub(crate) fn surveillance_ca_net_state_for_test(s: &Surveillance, now_ns: i64) -> String {
    format!(
        "{:?}",
        oa_safety::net::net_status(&s.states, &s.inhibits, NetId::ConflictAlert, now_ns).state
    )
}

#[cfg(test)]
pub(crate) fn surveillance_overlay_primitive_counts(s: &Surveillance) -> OverlayPrimitiveCounts {
    OverlayPrimitiveCounts {
        lines: s.scope.list.lines.x0.len(),
        rects: s.scope.list.rects.x0.len(),
        circles: s.scope.list.circles.x.len(),
        polylines: s.scope.list.polylines.start.len(),
        poly_vertices: s.scope.list.poly_x.len(),
        texts: s.scope.list.texts.x.len(),
        text_bytes: s.scope.list.text.len(),
        layers_used: s.scope.list.layers_used,
    }
}

/// Test-only: target-coloured lines on the symbol layer, which include the dashed outlines of
/// unplaced blocks.
#[cfg(test)]
pub(crate) fn surveillance_symbol_layer_target_lines(s: &Surveillance) -> usize {
    let lines = &s.scope.list.lines;
    lines
        .colour
        .iter()
        .zip(&lines.layer)
        .filter(|&(&colour, &layer)| {
            colour == oa_display::palette::TARGET
                && layer == oa_display::core::traffic::LAYER_SYMBOL
        })
        .count()
}

/// True when both rows are rows of the coast list or the status area, one pitch (14 px, or the coast list's
/// at its size) apart in their padded boxes: the one overlap of bounds those two blocks of furniture are drawn with.
#[cfg(test)]
pub(crate) fn same_furniture_pitch(
    s: &Surveillance,
    a: &SurveillanceTextRow,
    b: &SurveillanceTextRow,
) -> bool {
    let (first, end) = s.scope.furniture_rows;
    let inside = |row: usize| row >= first && row < end;
    let coast = oa_display::core::coast_list::coast_list_pitch_px(s.sizes.coast_list);
    let apart = u32::try_from((a.bounds.y0 - b.bounds.y0).abs()).ok();
    inside(a.row) && inside(b.row) && (apart == Some(14) || apart == coast)
}

#[cfg(test)]
pub(crate) fn surveillance_text_rows(s: &Surveillance) -> Result<Vec<SurveillanceTextRow>, String> {
    let list = &s.scope.list;
    if list.texts.x.len() > 100_000 || !display_list_columns_consistent(list) {
        return Err("surveillance text table is outside its bounded shape".into());
    }
    let mut rows = Vec::with_capacity(list.texts.x.len());
    for row in 0..list.texts.x.len() {
        let start = usize::try_from(*list.texts.start.get(row).ok_or("missing text offset")?)
            .map_err(|_| "text offset is not representable")?;
        let end = start
            .checked_add(
                usize::try_from(*list.texts.len.get(row).ok_or("missing text length")?)
                    .map_err(|_| "text length is not representable")?,
            )
            .ok_or("text span overflow")?;
        let text = list.text.get(start..end).ok_or("invalid text span")?;
        if text.is_empty() {
            continue;
        }
        let size = *list.texts.size.get(row).ok_or("missing text size")?;
        rows.push(SurveillanceTextRow {
            row,
            text: text.to_owned(),
            bounds: font::text_block_bounds_px(
                (
                    *list.texts.x.get(row).ok_or("missing text x")?,
                    *list.texts.y.get(row).ok_or("missing text y")?,
                ),
                size,
                *list.texts.align.get(row).ok_or("missing text alignment")?,
                text.chars().count(),
                1,
                u32::from(size).saturating_add(2),
            ),
        });
    }
    Ok(rows)
}

#[cfg(test)]
fn force_data_blocks(s: &mut Surveillance) {
    s.data_blocks_not_placed = s.data_blocks_not_placed.max(s.test_force_data_blocks);
}

/// Makes every later frame report at least `blocks` data blocks not placed.
#[cfg(test)]
pub(crate) fn surveillance_force_data_blocks_for_test(s: &mut Surveillance, blocks: usize) {
    s.test_force_data_blocks = blocks;
}

/// The colour the scope drew the text row `text` in, or `None` when no row has that text.
#[cfg(test)]
pub(crate) fn surveillance_text_colour(s: &Surveillance, text: &str) -> Option<u8> {
    let list = &s.scope.list;
    (0..list.texts.x.len())
        .find(|&row| text_at(list, row) == text)
        .and_then(|row| list.texts.colour.get(row).copied())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    /// The default style without the unknown-ownership mark; tests of the mark set it themselves.
    const NO_MARK: TrafficStyle = TrafficStyle {
        unknown_mark: false,
        ..DEFAULT_STYLE
    };
    use crate::track_counts::NotShownBasis;

    mod frame_index_tests;
    mod furniture_tests;
    mod overlap_tests;
    mod pointout_tests;
    mod radar_fusion_tests;
    mod raw_fallback_tests;
    mod seventh_a_tests;

    use oa_airspace::core::model::{self, Model};
    use oa_ca::{ca_cycle, AIRBORNE};
    use oa_display::core::alert_markers::MarkerState;
    use oa_scope_replay::adapt::{row_columns, ColumnBuf};
    use oa_scope_replay::store::store_add;

    const SPARSE_TEST_ADDRESS: u32 = 0x00ab_cdef;

    fn rate_row(flags: u16, rate_fpm: f32, var_fps2: f32) -> OutRow {
        OutRow {
            t_ns: 0,
            addr: 1,
            ident: NO_IDENT,
            ident_ns: i64::MIN,
            ident_conflict: 0,
            lat_e7: 0,
            lon_e7: 0,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            pos_cov_m2: [100.0, 0.0, 100.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            turn_rate_rps: 0.0,
            alt_ft: 5_000.0,
            alt_var_ft2: 100.0,
            vrate_fpm: rate_fpm,
            vrate_var_fps2: var_fps2,
            mu_h: [1.0, 0.0],
            mu_v: [1.0, 0.0],
            flags,
        }
    }

    fn track_at(address: u32, lat_e7: i32, lon_e7: i32) -> ObservedTrack {
        ObservedTrack {
            state_ns: 0,
            newest_source_ns: 0,
            address,
            lat_e7,
            lon_e7,
            altitude_ft: 0,
            vertical_rate_fpm: 0,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        }
    }

    // REQ: OA-REG-061
    #[test]
    fn the_displayed_target_check_names_each_failure_exactly_as_the_scan_did() {
        let tracks = [
            track_at(5, 10, 20),
            track_at(5, 11, 21),
            track_at(7, 30, 40),
        ];
        // The first track of an address is the one compared.
        assert_eq!(check_displayed_tracks(&[5], &[10], &[20], &tracks), Ok(()));
        let position = Err("scope/CA position mismatch".to_owned());
        assert_eq!(
            check_displayed_tracks(&[5], &[11], &[21], &tracks),
            position
        );
        assert_eq!(
            check_displayed_tracks(&[5], &[10], &[21], &tracks),
            position
        );
        assert_eq!(
            check_displayed_tracks(&[5], &[11], &[20], &tracks),
            position
        );
        let identity = Err("scope/CA identity mismatch".to_owned());
        assert_eq!(
            check_displayed_tracks(&[6], &[10], &[20], &tracks),
            identity
        );
        assert_eq!(check_displayed_tracks(&[], &[], &[], &tracks), Ok(()));
        assert_eq!(check_displayed_tracks(&[5], &[10], &[20], &[]), identity);
        // A column shorter than the address column, after the identity is found.
        let short = Err("inconsistent tracker output columns".to_owned());
        assert_eq!(
            check_displayed_tracks(&[5, 7], &[10], &[20], &tracks),
            short
        );
        assert_eq!(check_displayed_tracks(&[5], &[10], &[], &tracks), short);
        // The first failure in display order is the one named.
        assert_eq!(
            check_displayed_tracks(&[6, 5], &[0, 0], &[0, 0], &tracks),
            identity
        );
        assert_eq!(
            check_displayed_tracks(&[5, 6], &[0, 0], &[0, 0], &tracks),
            position
        );
    }

    // REQ: OA-REG-061
    #[test]
    fn the_displayed_target_check_equals_the_scan_over_10000_random_cases() {
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as u32
        };
        for _ in 0..10_000 {
            let tracks: Vec<_> = (0..next(9))
                .map(|_| track_at(next(6), next(3) as i32, next(3) as i32))
                .collect();
            let shown = next(6) as usize;
            let addr: Vec<u32> = (0..shown).map(|_| next(7)).collect();
            let columns = |next: &mut dyn FnMut(u64) -> u32| -> Vec<i32> {
                let len = if next(8) == 0 {
                    shown.saturating_sub(1)
                } else {
                    shown
                };
                (0..len).map(|_| next(3) as i32).collect()
            };
            let (lat, lon) = (columns(&mut next), columns(&mut next));
            assert_eq!(
                check_displayed_tracks(&addr, &lat, &lon, &tracks),
                check_displayed_tracks_scan(&addr, &lat, &lon, &tracks)
            );
        }
    }

    // The table build of the measurement times, kept as the oracle of the merge.
    fn measurement_times_table(snapshot: &TrackOutput, tracks: &[ObservedTrack]) -> Vec<i64> {
        let measured: BTreeMap<u32, i64> = tracks
            .iter()
            .map(|track| (track.address, track.newest_source_ns))
            .collect();
        snapshot
            .addr
            .iter()
            .map(|address| measured.get(address).copied().unwrap_or(0))
            .collect()
    }

    // REQ: OA-REG-061
    #[test]
    fn the_displayed_target_check_and_the_measurement_times_equal_their_tables_on_sorted_input() {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n) as u32
        };
        for case in 0..10_000 {
            // Strictly rising track addresses, rows rising with repeats, now and then a mismatch,
            // a short column, an empty side, or a break of the order.
            let mut tracks = Vec::new();
            let mut address = 0;
            for _ in 0..next(9) {
                address += 1 + next(3);
                let mut t = track_at(address, next(3) as i32, next(3) as i32);
                t.newest_source_ns = i64::from(next(50)) + 1;
                tracks.push(t);
            }
            if case % 7 == 0 && tracks.len() > 1 {
                tracks.swap(0, 1);
            }
            if case % 11 == 0 {
                if let Some(first) = tracks.first().copied() {
                    tracks.push(first);
                }
            }
            let mut addr = Vec::new();
            let mut a = 0;
            for _ in 0..next(8) {
                a += next(3);
                addr.push(a);
            }
            if case % 5 == 0 && addr.len() > 1 {
                addr.swap(0, 1);
            }
            let shown = addr.len();
            let pick = |next: &mut dyn FnMut(u64) -> u32, rows: &[ObservedTrack], lat: bool| {
                let len = if next(9) == 0 {
                    shown.saturating_sub(1)
                } else {
                    shown
                };
                (0..len)
                    .map(|i| {
                        let hit = addr
                            .get(i)
                            .and_then(|a| rows.iter().find(|t| t.address == *a));
                        match (hit, next(6) == 0) {
                            (Some(t), false) if lat => t.lat_e7,
                            (Some(t), false) => t.lon_e7,
                            _ => next(3) as i32,
                        }
                    })
                    .collect::<Vec<i32>>()
            };
            let lat = pick(&mut next, &tracks, true);
            let lon = pick(&mut next, &tracks, false);
            assert_eq!(
                check_displayed_tracks(&addr, &lat, &lon, &tracks),
                check_displayed_tracks_scan(&addr, &lat, &lon, &tracks),
                "{addr:?} {tracks:?}"
            );
            let mut out = output_new(addr.len().max(1));
            out.addr.extend_from_slice(&addr);
            assert_eq!(
                measurement_times(&out, &tracks),
                measurement_times_table(&out, &tracks)
            );
        }
        // Empty sets.
        let out = output_new(1);
        assert!(measurement_times(&out, &[]).is_empty());
        assert_eq!(check_displayed_tracks(&[], &[], &[], &[]), Ok(()));
    }

    // The rate bound is 5 ft/s, so a variance of 25 (ft/s)^2 is the largest known one.
    #[test]
    fn a_rate_is_passed_on_only_when_altitude_is_present_and_its_std_is_within_the_bound() {
        assert_eq!(known_vrate_fpm(&rate_row(O_HAS_ALT, -600.0, 1.0)), -600.0);
        assert_eq!(known_vrate_fpm(&rate_row(O_HAS_ALT, -600.0, 25.0)), -600.0);
        for var in [25.5, 180.0, f32::NAN, f32::INFINITY, -1.0] {
            assert!(known_vrate_fpm(&rate_row(O_HAS_ALT, -600.0, var)).is_nan());
        }
        assert!(known_vrate_fpm(&rate_row(0, -600.0, 1.0)).is_nan());
    }

    // An unknown rate reaches the conflict alert as NaN and terrain warning as the conservative
    // rate with the flag (OA-MSAW-018); both count it. A known rate passes to the conflict alert
    // as it is and to the terrain warning less two standard deviations.
    #[test]
    fn unknown_rate_rows_reach_conflict_alert_as_nan_and_terrain_warning_flagged_and_are_counted() {
        let s = surveillance_new(test_model(), test_config(100.0)).expect("surveillance");
        let newest = [LiveRow {
            address: 1,
            order: 0,
            newest_ns: 0,
        }];
        for (var, known) in [(180.0_f32, false), (1.0, true)] {
            let row = rate_row(O_HAS_ALT, -600.0, var);
            let mut out = output_new(1);
            oa_track::output_push(&mut out, &row);
            let mut prepared = PreparedFrameRows {
                snapshot: output_new(1),
                ca_rows: Vec::new(),
                tracks: Vec::new(),
                flags: Vec::new(),
                msaw_rows: Vec::new(),
                msaw_altitude_source_unknown: 0,
                ca_rate_unknown_rows: 0,
                ca_rate_unknown_causes: [0; RATE_CAUSES],
                ca_rate_outcomes: [0; RATE_OUTCOMES],
                msaw_rate_unknown_rows: 0,
                duplicate_rows_replaced: 0,
                live_without_row: Vec::new(),
                live_now: Vec::new(),
            };
            append_current_track_row(&s, 0, &out, &newest, 1, 0, &mut prepared).expect("row");
            append_msaw_track(&s, 0, 1, row, 100.0, &mut prepared).expect("msaw row");
            let ca = prepared.ca_rows[0].vrate_fpm;
            let msaw = &prepared.msaw_rows[0];
            let unknown = u32::from(!known);
            assert_eq!(ca.is_nan(), !known);
            assert!(msaw.vrate_fpm.is_finite());
            assert_eq!(msaw.flags & oa_msaw::F_RATE_UNKNOWN != 0, !known);
            assert_eq!(prepared.ca_rate_unknown_rows, unknown);
            assert_eq!(prepared.msaw_rate_unknown_rows, unknown);
            if known {
                // 1 (ft/s)^2 is a standard deviation of 60 fpm: -600 less 120.
                assert_eq!((ca, msaw.vrate_fpm), (-600.0, -720.0));
            } else {
                // 180 (ft/s)^2 is 13.4 ft/s: -600 less 1,609 fpm.
                assert!(
                    msaw.vrate_fpm < -2_200.0 && msaw.vrate_fpm > -2_220.0,
                    "{}",
                    msaw.vrate_fpm
                );
            }
        }
    }

    // The terrain warning takes the aircraft's own descent when it is the worse.
    // REQ: OA-MSAW-018
    #[test]
    fn the_terrain_warning_rate_takes_the_aircrafts_own_reported_descent_within_ten_seconds() {
        let own = |reported: Option<i32>, at_ns: i64| {
            let mut s = new_surveillance();
            let evidence = BaroEvidence {
                own: oa_msaw::OwnRate::new(0, 5_000, reported),
            };
            s.baro_seen.insert(1, evidence);
            let row = rate_row(O_HAS_ALT, -600.0, 1.0);
            let mut prepared = PreparedFrameRows {
                snapshot: output_new(1),
                ca_rows: Vec::new(),
                tracks: Vec::new(),
                flags: Vec::new(),
                msaw_rows: Vec::new(),
                msaw_altitude_source_unknown: 0,
                ca_rate_unknown_rows: 0,
                ca_rate_unknown_causes: [0; RATE_CAUSES],
                ca_rate_outcomes: [0; RATE_OUTCOMES],
                msaw_rate_unknown_rows: 0,
                duplicate_rows_replaced: 0,
                live_without_row: Vec::new(),
                live_now: Vec::new(),
            };
            append_msaw_track(&s, at_ns, 1, row, 100.0, &mut prepared).expect("msaw row");
            prepared.msaw_rows[0].vrate_fpm
        };
        // Tracker -600 less 120 is -720; the aircraft reports -2,000 fpm, which is -2,400.
        assert_eq!(own(Some(-2_000), 10 * SECOND_NS), -2_400.0);
        // Ten seconds and a nanosecond after the report: not used.
        assert_eq!(own(Some(-2_000), 10 * SECOND_NS + 1), -720.0);
        // A reported climb does not lower the descent predicted.
        assert_eq!(own(Some(3_000), 5 * SECOND_NS), -720.0);
        // No reported rate and one report only: none.
        assert_eq!(own(None, 5 * SECOND_NS), -720.0);
    }

    // A report's own vertical rate and its altitudes are kept for the terrain warning.
    // REQ: OA-MSAW-018
    #[test]
    fn a_newer_report_replaces_the_reported_rate_and_an_older_one_is_left_out() {
        let mut s = new_surveillance();
        note_baro_evidence(&mut s, 1, SECOND_NS, 5_000, Some(-1_500));
        assert_eq!(s.baro_seen[&1].own.rate_fpm_at(SECOND_NS), Some(-1_500));
        note_baro_evidence(&mut s, 1, 2 * SECOND_NS, 4_975, None);
        assert_eq!(s.baro_seen[&1].own.rate_fpm_at(2 * SECOND_NS), None);
        note_baro_evidence(&mut s, 1, SECOND_NS, 9_000, Some(-9_000));
        assert_eq!(s.baro_seen[&1].alt_ft(), 4_975);
        assert_eq!(s.baro_seen[&1].own.rate_fpm_at(2 * SECOND_NS), None);
    }

    /// A feed of `count` aircraft reporting every 5 s from 1 s to 61 s; the flag of the aircraft 1
    /// being coasting at each of `look` seconds, and the feed's interval at the end.
    fn five_second_feed(count: u32, look: &[i64]) -> Result<(Vec<bool>, (i64, u64)), String> {
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let mut sequence = 0u64;
        let mut coasting = Vec::new();
        for time in 1..=80_i64 {
            let now = time * SECOND_NS;
            surveillance_begin(&mut s, now)?;
            if time <= 61 && (time - 1) % 5 == 0 {
                for address in 1..=count {
                    sequence += 1;
                    let mut event = position(now, now, address, sequence);
                    event.identity.flight_gufi = u128::from(address);
                    surveillance_event(&mut s, &event)?;
                }
            }
            let frame = surveillance_finish(&mut s, None)?;
            if look.contains(&time) {
                let row = frame
                    .tracks
                    .iter()
                    .zip(&frame.flags)
                    .find(|(track, _)| track.address == 1)
                    .ok_or("the aircraft has no row")?;
                coasting.push(row.1 & O_COAST != 0);
            }
        }
        Ok((coasting, feed_expected_interval(&s)))
    }

    // REQ: OA-TRK-012
    #[test]
    fn a_feed_that_reports_every_five_seconds_does_not_read_as_coasting_between_reports(
    ) -> Result<(), String> {
        // Last report at 61 s: 4 s after it is 65, 14 s is 75, 16 s is 77. The feed's figure is
        // 5.125 s, so three of them are 15.375 s.
        let (coasting, feed) = five_second_feed(150, &[65, 75, 77])?;
        assert_eq!(coasting, [false, false, true]);
        assert_eq!(feed, (5_125_000_000, 0));
        // Too few gaps in the window for a figure: the configured second stands, so the aircraft
        // is coasting 4 s after its last report, and the feed shows none.
        let (coasting, feed) = five_second_feed(5, &[65, 75])?;
        assert_eq!(coasting, [true, true]);
        assert_eq!(feed, (0, 0));
        Ok(())
    }

    // REQ: OA-TRK-012
    #[test]
    fn the_safety_nets_coast_a_track_by_the_age_of_its_report_whatever_the_feeds_interval_is(
    ) -> Result<(), String> {
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let mut sequence = 0u64;
        let mut at = |s: &mut Surveillance, time: i64| -> Result<Option<u16>, String> {
            let now = time * SECOND_NS;
            surveillance_begin(s, now)?;
            if time <= 61 && (time - 1) % 5 == 0 {
                for address in 1..=150u32 {
                    sequence += 1;
                    let mut event = position(now, now, address, sequence);
                    event.identity.flight_gufi = u128::from(address);
                    surveillance_event(s, &event)?;
                }
            }
            let frame = surveillance_finish(s, None)?;
            frame
                .tracks
                .iter()
                .zip(&frame.flags)
                .find(|(track, _)| track.address == 1)
                .map(|(_, flags)| *flags)
                .map_or(Ok(None), |flags| Ok::<_, String>(Some(flags)))
        };
        let mut label = None;
        for time in 1..=65 {
            label = at(&mut s, time)?;
        }
        let label = label.ok_or("the aircraft has no row at 65 s")?;
        // 4 s after the last report of a feed of 5.125 s: the label is not coasting, the nets'
        // coasting is, as with the configured second (3 of them, 3 s).
        assert_eq!(label & O_COAST, 0);
        assert!(coasting_by_report_age(&s, 1, 65 * SECOND_NS, label));
        // 3 s after the report it is not (the age must pass the limit).
        assert!(!coasting_by_report_age(&s, 1, 64 * SECOND_NS, 0));
        // A row that says coasting is, and an address with no track is not.
        assert!(coasting_by_report_age(&s, 1, 61 * SECOND_NS, O_COAST));
        assert!(!coasting_by_report_age(&s, 9_999, 65 * SECOND_NS, 0));
        Ok(())
    }

    // REQ: OA-CA-064
    #[test]
    fn the_bound_of_a_measurement_is_refused_outside_the_range_and_none_is_the_adaptation_value() {
        assert_eq!(vrate_bound_for(0), CA_VRATE_BOUND_FPM);
        assert_eq!(vrate_bound_for(10_000), 10_000.0);
        assert_eq!(vrate_bound_for(20_000), 20_000.0);
        assert_eq!(CA_VRATE_BOUND_FPM, 10_000.0);
        assert!(set_measurement_vrate_bound_fpm(1_999).is_err());
        assert!(set_measurement_vrate_bound_fpm(60_000).is_err());
        assert!(set_measurement_vrate_bound_fpm(0).is_err());
        // Nothing was set by the refusals.
        assert_eq!(ca_vrate_bound_fpm(), CA_VRATE_BOUND_FPM);
    }

    // REQ: OA-CA-065
    #[test]
    fn the_cause_of_an_unknown_rate_is_named_and_every_cause_has_its_own_name() -> Result<(), String>
    {
        let names: std::collections::BTreeSet<String> =
            (0..RATE_CAUSES).map(rate_cause_name).collect();
        assert_eq!(names.len(), RATE_CAUSES);
        assert_eq!(
            rate_cause_name(0),
            "no altitude, no evidence kept, up to 1 s old"
        );
        assert_eq!(
            rate_cause_name(12 + 8 + 3),
            "altitude, newest report with a rate, over 21 s"
        );
        assert_eq!(
            rate_cause_name(RATE_CAUSES - 1),
            "widened on a fast reported rate"
        );
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let t0 = 1_000 * SECOND_NS;
        // No evidence for an address: the none cause, with and without an altitude.
        assert_eq!(rate_cause(&s, 5, t0, true, false), 12);
        assert_eq!(rate_cause(&s, 5, t0, false, false), 0);
        assert_eq!(rate_cause(&s, 5, t0, true, true), RATE_CAUSES - 1);
        for (rate, ages, want) in [
            (None, [0, 1, 5, 6, 21, 22], [16, 16, 17, 18, 18, 19]),
            (Some(100), [0, 1, 5, 6, 21, 22], [20, 20, 21, 22, 22, 23]),
        ] {
            for (age, want) in ages.into_iter().zip(want) {
                s.baro_seen.clear();
                s.baro_seen.insert(
                    5,
                    BaroEvidence {
                        own: oa_msaw::OwnRate::new(t0 - age * SECOND_NS, 5_000, rate),
                    },
                );
                assert_eq!(
                    rate_cause(&s, 5, t0, true, false),
                    want,
                    "{rate:?} age {age}"
                );
            }
        }
        Ok(())
    }

    // REQ: OA-CA-065
    #[test]
    fn what_is_made_of_the_aircrafts_own_report_is_named_and_the_pairs_of_reports_are_measured(
    ) -> Result<(), String> {
        assert!((0..RATE_OUTCOMES).all(|k| !rate_outcome_name(k).is_empty()));
        assert!(rate_outcome_name(RATE_OUTCOMES).is_empty());
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let t0 = 1_000 * SECOND_NS;
        // No evidence.
        assert_eq!(reported_rate_outcome(&s, 5, t0).1, 1);
        // A report that carried no rate (the altitudes are too close to give one).
        note_baro_evidence(&mut s, 5, t0 - 2 * SECOND_NS, 5_000, None);
        assert_eq!(reported_rate_outcome(&s, 5, t0).1, 2);
        // A newer report with a rate, 1 s old: given, with 500 ft/min of growth for the second.
        note_baro_evidence(&mut s, 5, t0 - SECOND_NS, 5_000, Some(100));
        assert_eq!(reported_rate_outcome(&s, 5, t0).0 .1, 500);
        assert_eq!(reported_rate_outcome(&s, 5, t0).1, 0);
        // A fast rate is not given.
        note_baro_evidence(&mut s, 6, t0 - SECOND_NS, 9_000, Some(-9_500));
        assert_eq!(reported_rate_outcome(&s, 6, t0).1, 4);
        // Every pair of consecutive reports of an address was measured: address 5 has one pair,
        // and the first of its two reports carried no rate, so no change of rate was taken.
        let (pairs, rate_pairs) = s.rate_stats.pairs();
        assert_eq!((pairs, rate_pairs), (1, 0));
        Ok(())
    }

    // REQ: OA-CA-064
    #[test]
    fn a_reported_rate_widens_the_bound_on_its_aircraft_to_one_and_a_fifth_of_itself(
    ) -> Result<(), String> {
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let base = 1_893_456_780 * SECOND_NS;
        let bound = |s: &Surveillance, address: u32, at: i64| own_rate_bound_fpm(s, address, at);
        // No report, or none with a rate: the default (zero).
        assert_eq!(bound(&s, 1, base), 0);
        keep_reported_rate(&mut s, 2, base, None);
        assert_eq!(bound(&s, 2, base), 0);
        // 1.2 times the rate, rounded up, and only when it is above the 10,000 default: 8,333
        // gives 10,000 (the default), 8,334 gives 10,001, either sign.
        for (rate, expected) in [
            (0, 0),
            (8_333, 0),
            (-8_333, 0),
            (8_334, 10_001),
            (-8_334, 10_001),
            // 12 r mod 10 is 0, 2 and 8 here, so the round up is exact at each remainder.
            (8_350, 10_020),
            (8_351, 10_022),
            (-8_351, 10_022),
            (8_354, 10_025),
            (-19_264, 23_117),
            (54_612, 65_535),
            (54_613, 65_535),
            (60_000, 65_535),
        ] {
            keep_reported_rate(&mut s, 3, base, Some(rate));
            assert_eq!(bound(&s, 3, base), expected, "{rate}");
            s.fast_rates.clear();
        }
        // The report must be at most 10 s old: exactly 10 s counts, a nanosecond more does not.
        keep_reported_rate(&mut s, 4, base, Some(-19_264));
        assert_eq!(bound(&s, 4, base + REPORTED_RATE_FRESH_NS), 23_117);
        assert_eq!(bound(&s, 4, base + REPORTED_RATE_FRESH_NS + 1), 0);
        // A report dated after the cycle is no evidence of anything.
        assert_eq!(bound(&s, 4, base - 1), 0);
        // A newer report without a rate leaves it to age out; one with a rate the default covers
        // takes it away; an older report changes nothing.
        keep_reported_rate(&mut s, 4, base + SECOND_NS, None);
        assert_eq!(bound(&s, 4, base + SECOND_NS), 23_117);
        keep_reported_rate(&mut s, 4, base - SECOND_NS, Some(0));
        assert_eq!(bound(&s, 4, base + SECOND_NS), 23_117);
        keep_reported_rate(&mut s, 4, base + 2 * SECOND_NS, Some(-9_000));
        assert_eq!(bound(&s, 4, base + 2 * SECOND_NS), 10_800);
        keep_reported_rate(&mut s, 4, base + 3 * SECOND_NS, Some(-4_800));
        assert_eq!(bound(&s, 4, base + 3 * SECOND_NS), 0);
        assert!(s.fast_rates.is_empty());
        // An older fast report does not replace a newer one.
        keep_reported_rate(&mut s, 5, base + 5 * SECOND_NS, Some(20_000));
        keep_reported_rate(&mut s, 5, base, Some(-30_000));
        assert_eq!(bound(&s, 5, base + 5 * SECOND_NS), 24_000);
        // Pruning keeps what is at most 10 s old at the frame time and nothing older.
        prune_fast_rates(
            &mut s.fast_rates,
            base + 5 * SECOND_NS + REPORTED_RATE_FRESH_NS,
        );
        assert_eq!(s.fast_rates.len(), 1);
        prune_fast_rates(
            &mut s.fast_rates,
            base + 5 * SECOND_NS + REPORTED_RATE_FRESH_NS + 1,
        );
        assert!(s.fast_rates.is_empty());
        // The table is bounded by the altitude table's size; a new address beyond it is counted.
        let room = s.profile.max_baro_evidence;
        for address in 0..u32::try_from(room).map_err(|_| "room")? {
            keep_reported_rate(&mut s, 100 + address, base, Some(20_000));
        }
        let full = |s: &Surveillance| {
            (
                s.fast_rates.len(),
                s.fast_rates_table_full,
                s.baro_table_full,
            )
        };
        assert_eq!(full(&s), (room, 0, 0));
        keep_reported_rate(&mut s, 99, base, Some(20_000));
        assert_eq!(full(&s), (room, 1, 0));
        assert_eq!(bound(&s, 99, base), 0);
        // A covered rate of a new address needs no room, so it is not counted.
        keep_reported_rate(&mut s, 98, base, Some(100));
        assert_eq!(full(&s), (room, 1, 0));
        Ok(())
    }

    // REQ: OA-CA-064
    #[test]
    fn a_fast_reported_rate_is_kept_though_the_tracker_rejects_its_altitude() -> Result<(), String>
    {
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let base = 1_893_456_780 * SECOND_NS;
        for second in 1..=3i64 {
            let time = base + second * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let mut event = position(time, time, 7, u64::try_from(second).map_err(|_| "second")?);
            event.identity.flight_gufi = 7;
            surveillance_event(&mut s, &event)?;
            surveillance_finish(&mut s, None)?;
        }
        assert!(s.fast_rates.is_empty());
        // 9,000 ft away in a second with a rate of -19,264: the tracker gates the altitude.
        let time = base + 4 * SECOND_NS;
        surveillance_begin(&mut s, time)?;
        let mut event = position(time, time, 7, 4);
        event.identity.flight_gufi = 7;
        if let EventKind::Position {
            altitude_ft,
            vertical_rate_fpm,
            ..
        } = &mut event.kind
        {
            *altitude_ft = Some(11_000);
            *vertical_rate_fpm = Some(-19_264);
        }
        let rejected = tracker_stats(&s.tracker).alt_rejected;
        surveillance_event(&mut s, &event)?;
        assert_eq!(tracker_stats(&s.tracker).alt_rejected, rejected + 1);
        assert_eq!(
            s.fast_rates.get(&7),
            Some(&FastRate {
                source_ns: time,
                rate_fpm: -19_264
            })
        );
        assert_eq!(s.baro_seen[&7].source_ns(), base + 3 * SECOND_NS);
        assert_eq!(own_rate_bound_fpm(&s, 7, time), 23_117);
        surveillance_finish(&mut s, None)?;
        Ok(())
    }

    // REQ: OA-CA-064
    #[test]
    fn a_resync_report_records_its_altitude_and_rate_again() -> Result<(), String> {
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let base = 1_893_456_780 * SECOND_NS;
        let mut sequence = 0u64;
        // An aircraft at 200 m/s east for 20 s, then five reports 1,500 m north of the line: the
        // tracker refuses four as jumps and restarts its filter at the fifth (a resync), which
        // drops what the session kept of the aircraft.
        for second in 0..=25i64 {
            let time = base + (second + 1) * SECOND_NS;
            sequence += 1;
            surveillance_begin(&mut s, time)?;
            let mut event = position(time, time, 7, sequence);
            event.identity.flight_gufi = 7;
            if let EventKind::Position {
                latitude_e7,
                longitude_e7,
                east_mmps,
                vertical_rate_fpm,
                ..
            } = &mut event.kind
            {
                *east_mmps = 200_000;
                *longitude_e7 = -870_000_000 + (200.0 * second as f64 / 0.008_3) as i32;
                if second >= 21 {
                    *latitude_e7 += 134_893;
                }
                if second == 25 {
                    *vertical_rate_fpm = Some(-19_264);
                }
            }
            surveillance_event(&mut s, &event)?;
            surveillance_finish(&mut s, None)?;
        }
        let time = base + 26 * SECOND_NS;
        let stats = *tracker_stats(&s.tracker);
        assert_eq!(stats.resyncs, 1, "{stats:?}");
        assert_eq!(s.baro_seen[&7].source_ns(), time);
        assert_eq!(s.fast_rates[&7].source_ns, time);
        Ok(())
    }

    // REQ: OA-CA-064
    #[test]
    fn the_age_of_the_altitude_is_that_of_the_altitude_not_of_the_newest_report(
    ) -> Result<(), String> {
        let mut s = surveillance_new(test_model(), test_config(100.0))?;
        let base = 1_893_456_780 * SECOND_NS;
        for second in 1..=2i64 {
            let time = base + second * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let mut event = position(time, time, 7, u64::try_from(second).map_err(|_| "second")?);
            event.identity.flight_gufi = 7;
            surveillance_event(&mut s, &event)?;
            surveillance_finish(&mut s, None)?;
        }
        // Position-only reports (no altitude, no rate) every second to second 40.
        for second in 3..=40i64 {
            let time = base + second * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let mut event = position(time, time, 7, u64::try_from(second).map_err(|_| "second")?);
            if let EventKind::Position {
                altitude_ft,
                vertical_rate_fpm,
                ..
            } = &mut event.kind
            {
                *altitude_ft = None;
                *vertical_rate_fpm = None;
            }
            surveillance_event(&mut s, &event)?;
            surveillance_finish(&mut s, None)?;
        }
        // The tracker's newest report is the 40 s one; the altitude is that of 2 s.
        assert_eq!(tracker_newest_update_ns(&s.tracker), base + 40 * SECOND_NS);
        assert_eq!(altitude_age_ds(&s, 7, base + 40 * SECOND_NS), 380);
        // Rounded up to the tenth, never down, and zero only at the altitude's own time.
        assert_eq!(altitude_age_ds(&s, 7, base + 2 * SECOND_NS), 0);
        assert_eq!(altitude_age_ds(&s, 7, base + 2 * SECOND_NS + 1), 1);
        assert_eq!(
            altitude_age_ds(&s, 7, base + 2 * SECOND_NS + 100_000_000),
            1
        );
        assert_eq!(
            altitude_age_ds(&s, 7, base + 2 * SECOND_NS + 100_000_001),
            2
        );
        // An aircraft with no accepted altitude, or one dated later than the frame, is as old as
        // the count goes, and so is one older than the count.
        assert_eq!(altitude_age_ds(&s, 8, base + 40 * SECOND_NS), u16::MAX);
        assert_eq!(altitude_age_ds(&s, 7, base + SECOND_NS), u16::MAX);
        let limit = base + 2 * SECOND_NS + 65_535 * 100_000_000;
        assert_eq!(altitude_age_ds(&s, 7, limit), 65_535);
        assert_eq!(altitude_age_ds(&s, 7, limit + 1), u16::MAX);
        // The row built for the frame carries it.
        let newest = [LiveRow {
            address: 7,
            order: 0,
            newest_ns: base + 40 * SECOND_NS,
        }];
        let row = rate_row(O_HAS_ALT, -600.0, 180.0);
        let mut out = output_new(1);
        oa_track::output_push(&mut out, &row);
        let mut prepared = PreparedFrameRows {
            snapshot: output_new(1),
            ca_rows: Vec::new(),
            tracks: Vec::new(),
            flags: Vec::new(),
            msaw_rows: Vec::new(),
            msaw_altitude_source_unknown: 0,
            ca_rate_unknown_rows: 0,
            ca_rate_unknown_causes: [0; RATE_CAUSES],
            ca_rate_outcomes: [0; RATE_OUTCOMES],
            msaw_rate_unknown_rows: 0,
            duplicate_rows_replaced: 0,
            live_without_row: Vec::new(),
            live_now: Vec::new(),
        };
        append_current_track_row(
            &s,
            base + 40 * SECOND_NS,
            &out,
            &newest,
            7,
            0,
            &mut prepared,
        )?;
        assert_eq!(prepared.ca_rows[0].alt_age_ds, 380);
        // A rate reported with a newer altitude widens the bound of the row that carries it
        // (OA-CA-064), 10 s before the row's time.
        // The tracker's rate is known here (a small variance), and is used until the aircraft
        // reports one beyond the default bound, which makes it unknown to the alert.
        let mut known_out = output_new(1);
        oa_track::output_push(&mut known_out, &rate_row(O_HAS_ALT, -600.0, 1.0));
        let mut before = PreparedFrameRows {
            snapshot: output_new(1),
            ca_rows: Vec::new(),
            tracks: Vec::new(),
            flags: Vec::new(),
            msaw_rows: Vec::new(),
            msaw_altitude_source_unknown: 0,
            ca_rate_unknown_rows: 0,
            ca_rate_unknown_causes: [0; RATE_CAUSES],
            ca_rate_outcomes: [0; RATE_OUTCOMES],
            msaw_rate_unknown_rows: 0,
            duplicate_rows_replaced: 0,
            live_without_row: Vec::new(),
            live_now: Vec::new(),
        };
        append_current_track_row(
            &s,
            base + 40 * SECOND_NS,
            &known_out,
            &newest,
            7,
            0,
            &mut before,
        )?;
        // The altitude is 38 s old, and the rate is still known: the row carries its drift, three
        // sigma of a variance of 1 being 180 ft/min, under the floor of 500 (OA-CA-064).
        assert_eq!(
            (before.ca_rows[0].vrate_fpm, before.ca_rows[0].bound_fpm),
            (-600.0, 500)
        );
        keep_reported_rate(&mut s, 7, base + 30 * SECOND_NS, Some(-19_264));
        let mut prepared = PreparedFrameRows {
            snapshot: output_new(1),
            ca_rows: Vec::new(),
            tracks: Vec::new(),
            flags: Vec::new(),
            msaw_rows: Vec::new(),
            msaw_altitude_source_unknown: 0,
            ca_rate_unknown_rows: 0,
            ca_rate_unknown_causes: [0; RATE_CAUSES],
            ca_rate_outcomes: [0; RATE_OUTCOMES],
            msaw_rate_unknown_rows: 0,
            duplicate_rows_replaced: 0,
            live_without_row: Vec::new(),
            live_now: Vec::new(),
        };
        append_current_track_row(
            &s,
            base + 40 * SECOND_NS,
            &known_out,
            &newest,
            7,
            0,
            &mut prepared,
        )?;
        assert_eq!(prepared.ca_rows[0].alt_age_ds, 380);
        assert_eq!(prepared.ca_rows[0].bound_fpm, 23_117);
        assert!(prepared.ca_rows[0].vrate_fpm.is_nan());
        assert_eq!(prepared.ca_rate_unknown_rows, 1);
        Ok(())
    }

    // A horizontal resync where the altitude also jumped restarts the vertical channel: the row
    // the tracker publishes for it has no known rate, so both safety consumers get it as NaN and
    // count it as unknown (conflict alert then tests the pair horizontally only, flagged). The
    // rows before it, and a resync that left the altitude alone, keep a known rate.
    // REQ: OA-CA-009, OA-TRK-007, OA-TRK-414
    #[test]
    fn a_resync_that_restarts_the_vertical_channel_reaches_both_consumers_as_an_unknown_rate() {
        let s = surveillance_new(test_model(), test_config(100.0)).expect("surveillance");
        let step = |t: i64, north_m: f64, alt_ft: i32| Measurement {
            toa_ns: t * 1_000_000_000,
            pos_cov_m2: [100.0, 0.0, 100.0],
            vel_cov_m2s2: [1.0, 0.0, 1.0],
            vel_east_mps: 200.0,
            vel_north_mps: 0.0,
            lat_e7: 410_000_000 + (north_m / 0.011_119_49) as i32,
            lon_e7: -870_000_000 + (200.0 * t as f64 / 0.008_3) as i32,
            alt_ft,
            vrate_fpm: -1_283,
            addr: 7,
            alt_quant_ft: 25,
            sensor: 1,
            ident: oa_track::NO_IDENT,
            flags: M_HAS_VEL,
            category: 0,
            vel_lag_s: 0.0,
        };
        for (jump_ft, known_after) in [(0, true), (3_000, false)] {
            let mut tracker = tracker_new(&DEFAULT_CONFIG).expect("tracker");
            let mut out = output_new(1 << 12);
            let descent = |t: i64| 6_000 - (1_283 * t / 60 / 25) as i32 * 25;
            // The report after the gap restarts the filter at once when its altitude jumped (the
            // large move refused its altitude); without the jump, two consistent reports do.
            let resync_s = if jump_ft == 0 { 37 } else { 35 };
            for t in (0..=20).chain(35..=resync_s) {
                let (north, jump) = if t >= 35 {
                    (1_500.0, jump_ft)
                } else {
                    (0.0, 0)
                };
                tracker_update(&mut tracker, &step(t, north, descent(t) + jump), &mut out);
            }
            assert_eq!(tracker_stats(&tracker).resyncs, 1);
            let (row, _, _) = oa_track::tracker_predict(&tracker, 7, resync_s * 1_000_000_000)
                .expect("the resync's row");
            let newest = [LiveRow {
                address: 7,
                order: 0,
                newest_ns: resync_s * 1_000_000_000_i64,
            }];
            let mut prepared = PreparedFrameRows {
                snapshot: output_new(1),
                ca_rows: Vec::new(),
                tracks: Vec::new(),
                flags: Vec::new(),
                msaw_rows: Vec::new(),
                msaw_altitude_source_unknown: 0,
                ca_rate_unknown_rows: 0,
                ca_rate_unknown_causes: [0; RATE_CAUSES],
                ca_rate_outcomes: [0; RATE_OUTCOMES],
                msaw_rate_unknown_rows: 0,
                duplicate_rows_replaced: 0,
                live_without_row: Vec::new(),
                live_now: Vec::new(),
            };
            let mut one = output_new(1);
            oa_track::output_push(&mut one, &row);
            append_current_track_row(
                &s,
                resync_s * 1_000_000_000,
                &one,
                &newest,
                7,
                0,
                &mut prepared,
            )
            .expect("row");
            append_msaw_track(&s, resync_s * 1_000_000_000, 7, row, 100.0, &mut prepared)
                .expect("msaw row");
            assert_eq!(
                prepared.ca_rows[0].vrate_fpm.is_finite(),
                known_after,
                "{jump_ft}"
            );
            // The terrain warning is given a rate either way and flagged when it is unknown.
            assert!(prepared.msaw_rows[0].vrate_fpm.is_finite(), "{jump_ft}");
            assert_eq!(
                prepared.msaw_rows[0].flags & oa_msaw::F_RATE_UNKNOWN == 0,
                known_after,
                "{jump_ft}"
            );
            assert_eq!(prepared.ca_rate_unknown_rows, u32::from(!known_after));
            assert_eq!(prepared.msaw_rate_unknown_rows, u32::from(!known_after));
        }
    }

    fn test_config(range_nm: f64) -> SurveillanceConfig {
        SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm,
        }
    }

    fn test_model() -> Model {
        let mut model = Model {
            meta: model::Meta {
                nasr_effective: 20261101,
                cifp_cycle: 2611,
                artcc: "TEST".into(),
                buffer_m: 0,
                nasr_sha256: [0; 32],
                cifp_sha256: [0; 32],
            },
            strings: model::StrTable::default(),
            points: model::Points::default(),
            vertices: model::Vertices::default(),
            boundaries: model::Boundaries::default(),
            segments: model::Segments::default(),
            airways: model::Airways::default(),
            airway_legs: model::AirwayLegs::default(),
            procs: model::Procs::default(),
            routes: model::Routes::default(),
            legs: model::Legs::default(),
            preferred_route_state: model::preferred_route_state::UNAVAILABLE,
            preferred_routes: model::PreferredRoutes::default(),
            preferred_route_segments: model::PreferredRouteSegments::default(),
            mora: model::Mora::default(),
            unresolved: model::Unresolved::default(),
            disagreements: model::Disagreements::default(),
            cycle_override: None,
        };
        for (name, lat, lon) in [
            ("FIXA", 410_000_000, -870_000_000),
            ("FIXB", 410_000_000, -850_000_000),
        ] {
            let mut intern = |text: &str| {
                let index = model::StrIx::new(
                    u32::try_from(model.strings.offsets.len() - 1).unwrap_or(u32::MAX),
                );
                model.strings.text.push_str(text);
                model
                    .strings
                    .offsets
                    .push(u32::try_from(model.strings.text.len()).unwrap_or(u32::MAX));
                index
            };
            let ident = intern(name);
            let region = intern("K1");
            model.points.kind.push(model::point_kind::FIX);
            model.points.lat.push(lat);
            model.points.lon.push(lon);
            model.points.elev_ft.push(model::ELEV_NONE);
            model.points.ident.push(ident);
            model.points.alt_ident.push(model::StrIx::NONE);
            model.points.region.push(region);
            model.points.scope.push(model::StrIx::NONE);
            model.points.name.push(model::StrIx::NONE);
        }
        model
    }

    fn review_map_model() -> Model {
        use oa_airspace::core::model::{
            boundary_source, edge_interp, level, point_kind, proc_kind, stratum, time_code,
            AirwayLegIx, PointIx, PosE7, RouteIx, SegIx, Span, VertexIx,
        };

        let mut model = crate::cli::synthetic_model().expect("public synthetic adaptation");
        model.meta.artcc = "ZAU".into();
        let intern = |model: &mut Model, text: &str| {
            let index = model::StrIx::new(
                u32::try_from(model.strings.offsets.len() - 1).expect("small fixture index"),
            );
            model.strings.text.push_str(text);
            model
                .strings
                .offsets
                .push(u32::try_from(model.strings.text.len()).expect("small fixture string"));
            index
        };

        for (ident, latitude) in [("KAAA", 410_100_000), ("1AAA", 410_200_000)] {
            let ident_ix = intern(&mut model, ident);
            let region_ix = intern(&mut model, "K5");
            model.points.kind.push(point_kind::AIRPORT);
            model.points.lat.push(latitude);
            model.points.lon.push(-870_000_000);
            model.points.elev_ft.push(model::ELEV_NONE);
            model.points.ident.push(ident_ix);
            model.points.alt_ident.push(model::StrIx::NONE);
            model.points.region.push(region_ix);
            model.points.scope.push(model::StrIx::NONE);
            model.points.name.push(model::StrIx::NONE);
            model::bit_push(&mut model.points.src_nasr, true);
            model::bit_push(&mut model.points.src_cifp, false);
            model::bit_push(&mut model.points.in_area, true);
            model::bit_push(&mut model.points.cls_b, false);
            model::bit_push(&mut model.points.cls_c, false);
            model::bit_push(&mut model.points.cls_d, false);
            model::bit_push(&mut model.points.cls_e, false);
        }

        model.procs.kind.push(proc_kind::APPROACH);
        model.procs.airport.push(PointIx::new(2));
        let procedure_ident = intern(&mut model, "I09");
        model.procs.ident.push(procedure_ident);
        model.procs.name.push(model::StrIx::NONE);
        model.procs.routes.push(Span {
            start: RouteIx::new(0),
            len: 0,
        });
        model.procs.src_nasr = model::bit_zeros(1);
        model.procs.src_cifp = model::bit_zeros(1);
        model.procs.coded = model::bit_zeros(1);
        model::bit_set(&mut model.procs.coded, 0, true);

        for (facility, lat, lon) in [
            ("ZAU", 410_000_000, -870_000_000),
            ("ZMP", 410_200_000, -870_000_000),
        ] {
            let facility_ix = intern(&mut model, facility);
            let start = u32::try_from(model.vertices.len()).expect("small vertex fixture");
            for (latitude, longitude) in [
                (lat + 1_000_000, lon - 1_000_000),
                (lat + 1_000_000, lon + 1_000_000),
                (lat - 1_000_000, lon + 1_000_000),
                (lat - 1_000_000, lon - 1_000_000),
                (lat + 1_000_000, lon - 1_000_000),
            ] {
                model.vertices.push(PosE7 {
                    lat: latitude,
                    lon: longitude,
                });
            }
            model.boundaries.source.push(boundary_source::NASR_ARB);
            model.boundaries.stratum.push(stratum::ARTCC_HIGH);
            model.boundaries.edge_interp.push(edge_interp::PER_SEGMENT);
            model.boundaries.multiple.push(0);
            model.boundaries.facility.push(facility_ix);
            model.boundaries.name.push(model::StrIx::NONE);
            model.boundaries.floor_ft.push(model::ALT_NONE);
            model.boundaries.ceiling_ft.push(model::ALT_NONE);
            model.boundaries.time_code.push(time_code::UNKNOWN);
            model.boundaries.level.push(level::UNKNOWN);
            model.boundaries.vertices.push(Span {
                start: VertexIx::new(start),
                len: 5,
            });
            model.boundaries.segs.push(Span {
                start: SegIx::new(0),
                len: 0,
            });
        }
        model.boundaries.floor_agl = model::bit_zeros(2);
        model.boundaries.ceiling_agl = model::bit_zeros(2);
        model.boundaries.incomplete = model::bit_zeros(2);

        let airway_ident = intern(&mut model, "J80");
        model.airways.designator.push(airway_ident);
        model.airways.location.push(b'J');
        model.airways.legs.push(Span {
            start: AirwayLegIx::new(0),
            len: 1,
        });
        model.airway_legs.from.push(PointIx::new(0));
        model.airway_legs.to.push(PointIx::new(1));
        model.airway_legs.mea_ft.push(model::ALT_NONE);
        model.airway_legs.mea_opp_ft.push(model::ALT_NONE);
        model.airway_legs.gps_mea_ft.push(model::ALT_NONE);
        model.airway_legs.mea_dir.push(0);
        model.airway_legs.gps_mea_dir.push(0);
        model.airway_legs.gap = model::bit_zeros(1);
        model.airway_legs.signal_gap = model::bit_zeros(1);
        model.airway_legs.dogleg = model::bit_zeros(1);
        model
    }

    fn new_surveillance() -> Surveillance {
        surveillance_new(test_model(), test_config(100.0))
            .expect("synthetic surveillance setup is valid")
    }

    // REQ: OA-CA-036, OA-CA-063
    #[test]
    fn every_profile_and_preset_runs_conflict_alert_with_3_s_hysteresis_and_120_s_look_ahead() {
        let bytes = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\n";
        let preset = oa_ca::ca_preset_parse(bytes, "ZAU").expect("test preset parses");
        let profiles = [
            DEFAULT_SURVEILLANCE_PROFILE,
            crate::cli::regional_cli_runtime_profile(crate::cli::RegionalCliProfile::Default)
                .surveillance,
            crate::cli::regional_cli_runtime_profile(
                crate::cli::RegionalCliProfile::RecordedPeakRendered,
            )
            .surveillance,
            crate::cli::regional_cli_runtime_profile(
                crate::cli::RegionalCliProfile::RecordedHourRendered,
            )
            .surveillance,
            crate::scale_run::profile_for(false).surveillance,
            crate::scale_run::profile_for(true).surveillance,
        ];
        for profile in profiles {
            for preset in [None, Some(&preset)] {
                let config = regional_ca_config(profile, preset);
                assert_eq!(config.hysteresis_ns, 3 * SECOND_NS);
                assert_eq!(config.look_ahead_ns, 120 * SECOND_NS);
            }
        }
    }

    /// Two aircraft 10 m apart and level: in conflict from the first scan.
    fn conflict_scan(s: &mut Surveillance, time: i64) -> SurveillanceFrame {
        surveillance_begin(s, time).expect("begin conflict scan");
        for address in [0x123456, 0x123457] {
            let mut event = position(time, time, address, u64::try_from(time).unwrap());
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(s, &event).expect("conflict position is admitted");
        }
        surveillance_finish(s, None).expect("conflict frame is rendered")
    }

    // A track whose 95 % radius is over the conflict alert cap is counted in the frame and its data
    // block carries RCAP; the aircraft beside it, with a radius under the cap, does not. The cap is
    // set to 25 m for the test (the production cap is 100 km, which no report this small reaches):
    // a report of 10 m noise gives a track of about 17 m, one of 50 m noise a track of about 43 m.
    // REQ: OA-CA-004
    #[test]
    fn a_track_held_to_the_radius_cap_is_counted_in_the_frame_and_tagged_on_its_block() {
        let mut s = new_surveillance();
        let mut config = regional_ca_config(s.profile, None);
        config.r95_cap_m = 25.0;
        s.ca = oa_ca::ca_new(&config).expect("conflict alert state");
        let mut last = None;
        for second in 1..=4 {
            let time = second * SECOND_NS;
            surveillance_begin(&mut s, time).expect("begin scan");
            for address in [0x123456, 0x123457] {
                let mut event = position(time, time, address, u64::try_from(time).unwrap());
                event.identity.flight_gufi = u128::from(address);
                if let EventKind::Position {
                    accuracy,
                    latitude_e7,
                    ..
                } = &mut event.kind
                {
                    if address == 0x123456 {
                        accuracy.pos_sigma_mm = 50_000;
                    }
                    // Far apart, so neither has an alert: the mark is the track's, not the pair's.
                    *latitude_e7 += if address == 0x123456 { 0 } else { 30_000_000 };
                }
                surveillance_event(&mut s, &event).expect("position is admitted");
            }
            last = Some(surveillance_finish(&mut s, None).expect("frame is rendered"));
        }
        let frame = last.expect("a frame");
        assert_eq!(frame.ca_stats.r95_clamped, 1);
        let tagged = surveillance_text_rows(&s)
            .expect("text rows")
            .iter()
            .filter(|row| row.text.split(' ').any(|word| word == "RCAP"))
            .count();
        assert_eq!(tagged, 1);
    }

    // A track lost before the nets is input lost in that frame: the ledger reads it as doubt for the
    // alerts open then, and not in the frames before.
    // REQ: OA-REG-062
    #[test]
    fn lost_input_in_a_frame_reaches_the_onset_ledger_as_doubt_for_that_frame() {
        let mut s = new_surveillance();
        surveillance_enable_ca_onsets(&mut s).expect("ledger starts");
        let scan = |s: &mut Surveillance, second: i64| {
            let time = second * SECOND_NS;
            surveillance_begin(s, time).expect("begin scan");
            for address in [0x123456, 0x123457, 0x123458] {
                let mut event = position(time, time, address, u64::try_from(time).unwrap());
                event.identity.flight_gufi = u128::from(address);
                if address == 0x123458 {
                    // Well away from the pair, so it is never in conflict.
                    if let EventKind::Position { latitude_e7, .. } = &mut event.kind {
                        *latitude_e7 += 20_000_000;
                    }
                }
                surveillance_event(s, &event).expect("position is admitted");
            }
            surveillance_finish(s, None).expect("frame is rendered")
        };
        for second in 1..=4 {
            let frame = scan(&mut s, second);
            assert_eq!(frame.track_loss.tracks_not_shown, 0);
        }
        s.test_hidden_rows = vec![0x123458];
        let frame = scan(&mut s, 5);
        s.test_hidden_rows.clear();
        assert_eq!(frame.track_loss.tracks_not_shown, 1);
        let report = surveillance_take_ca_onsets(&mut s).expect("ledger report");
        let pair = report
            .records
            .iter()
            .find(|record| (record.addr_a, record.addr_b) == (0x123456, 0x123457))
            .expect("the pair is in conflict");
        assert_eq!(pair.doubt_ns, Some(5 * SECOND_NS));
    }

    // The onset ledger only reads the alert tables: the frames, the scope raster and the open
    // alerts of a session with it are those of a session without it.
    // REQ: OA-REG-062
    #[test]
    fn the_onset_ledger_changes_no_output() {
        let mut plain = new_surveillance();
        let mut measured = new_surveillance();
        surveillance_enable_ca_onsets(&mut measured).expect("ledger starts");
        for time in (1..=6).map(|second| second * SECOND_NS) {
            let a = conflict_scan(&mut plain, time);
            let b = conflict_scan(&mut measured, time);
            assert_eq!(a, b);
            assert_eq!(plain.scope.buf, measured.scope.buf);
            assert_eq!(ca_open(&plain.ca), ca_open(&measured.ca));
        }
        assert!(
            !ca_open(&measured.ca).is_empty(),
            "the fixture is in conflict"
        );
        assert!(surveillance_take_ca_onsets(&mut plain).is_none());
        let report = surveillance_take_ca_onsets(&mut measured).expect("ledger report");
        assert_eq!(report.records.len(), ca_open(&measured.ca).len());
        assert!(report.records.iter().all(|record| record.open_at_end));
        assert_eq!(report.overflow_observations, 0);
        // A copy for a runtime transaction carries the ledger.
        let mut again = new_surveillance();
        surveillance_enable_ca_onsets(&mut again).expect("ledger starts");
        conflict_scan(&mut again, SECOND_NS);
        let copy = checkpoint_clone(&again).expect("checkpoint copy");
        assert_eq!(surveillance_take_ca_onsets(&mut again), {
            let mut copy = copy;
            surveillance_take_ca_onsets(&mut copy)
        });
    }

    // Mutation killed: skip validation at the 100,000-row boundary or accept malformed text columns.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn appended_map_yield_checks_bounded_consistent_text_table() {
        use oa_display::core::list::{list_new, push_text, ListCaps};

        let mut list = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 100_000,
            text_bytes: 0,
        })
        .expect("list at the text-row boundary");
        for _ in 0..100_000 {
            push_text(
                &mut list,
                (0, 0),
                1,
                0,
                oa_display::core::palette::TEXT,
                LAYER_TEXT,
                "",
            )
            .expect("empty bounded text row");
        }
        assert_eq!(
            yield_map_labels_unpooled(&mut list, 100_000).expect("exact limit is accepted"),
            0
        );
        assert_eq!(list.texts.x.len(), 100_000);

        let mut malformed = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 1,
            text_bytes: 1,
        })
        .expect("single-row list");
        push_text(
            &mut malformed,
            (0, 0),
            1,
            0,
            oa_display::core::palette::TEXT,
            LAYER_TEXT,
            "x",
        )
        .expect("valid starting row");
        malformed.texts.layer.clear();
        assert!(yield_map_labels_unpooled(&mut malformed, 0).is_err());
        assert_eq!(malformed.texts.len.first(), Some(&1));

        let mut over_limit = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 100_001,
            text_bytes: 0,
        })
        .expect("list above the text-row boundary");
        for _ in 0..100_001 {
            push_text(
                &mut over_limit,
                (0, 0),
                1,
                0,
                oa_display::core::palette::TEXT,
                LAYER_TEXT,
                "",
            )
            .expect("empty bounded text row");
        }
        assert!(yield_map_labels_unpooled(&mut over_limit, 100_001).is_err());
        assert_eq!(over_limit.texts.x.len(), 100_001);
        assert!(yield_map_labels_unpooled(&mut list, 100_001).is_err());
        assert_eq!(list.texts.x.len(), 100_000);
    }

    // Mutation killed: leave ring/map labels over alert glyphs or hide live warning/traffic rows.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn appended_alert_yields_only_colliding_map_labels() {
        use oa_display::core::list::push_text;

        let mut session = new_surveillance();
        let list = &mut session.scope.list;
        push_text(
            list,
            (100 * 16, 100 * 16),
            8,
            0,
            oa_display::core::palette::TEXT,
            LAYER_BLOCK,
            "TRAFFIC",
        )
        .expect("retained traffic text");
        let colliding_map_row = list.texts.x.len();
        push_text(
            list,
            (300 * 16, 300 * 16),
            12,
            0,
            oa_display::core::palette::TEXT,
            LAYER_TEXT,
            "25",
        )
        .expect("synthetic map ring label");
        let retained_map_row = list.texts.x.len();
        push_text(
            list,
            (500 * 16, 300 * 16),
            12,
            0,
            oa_display::core::palette::TEXT,
            LAYER_TEXT,
            "30",
        )
        .expect("separate synthetic map label");
        let appended_start = list.texts.x.len();
        push_text(
            list,
            (300 * 16, 300 * 16),
            10,
            0,
            oa_display::core::palette::ALERT,
            LAYER_BLOCK,
            "MSAW W",
        )
        .expect("retained alert warning");

        let yielded =
            yield_map_labels_unpooled(list, appended_start).expect("bounded alert declutter");
        session.map_labels_yielded = yielded;
        assert_eq!(session.map_labels_yielded, 1);
        assert_eq!(
            yield_map_labels_unpooled(list, appended_start).expect("repeat declutter is bounded"),
            0,
            "already yielded labels are not counted twice"
        );
        assert_eq!(session.map_labels_yielded, 1);
        assert_eq!(yielded, 1);
        assert_eq!(list.texts.len.get(colliding_map_row), Some(&0));
        assert_ne!(list.texts.len.get(retained_map_row), Some(&0));
        assert_eq!(session.map_labels_yielded, 1);
        assert!(surveillance_current_warnings(&session)
            .expect("current warning evidence")
            .iter()
            .any(|warning| warning == "MAP LABELS YIELDED: 1"));
        let rows = surveillance_text_rows(&session).expect("renderable text metadata");
        assert!(!rows.iter().any(|row| row.text == "25"));
        assert!(rows.iter().any(|row| row.text == "30"));
        assert!(rows.iter().any(|row| row.text == "TRAFFIC"));
        assert!(rows.iter().any(|row| row.text == "MSAW W"));
        surveillance_begin(&mut session, SECOND_NS).expect("new scan resets per-frame count");
        assert_eq!(session.map_labels_yielded, 0);
        assert!(!surveillance_current_warnings(&session)
            .expect("warnings for the new scan")
            .iter()
            .any(|warning| warning.starts_with("MAP LABELS YIELDED:")));
    }

    fn one_line_bounds(list: &DisplayList, row: usize) -> Option<TextBounds> {
        Some(font::text_block_bounds_px(
            (*list.texts.x.get(row)?, *list.texts.y.get(row)?),
            *list.texts.size.get(row)?,
            *list.texts.align.get(row)?,
            text_at(list, row).chars().count(),
            1,
            u32::from(*list.texts.size.get(row)?).saturating_add(2),
        ))
    }

    // Mutation killed: place mode, MSAW, final-monitor, or safety text on a shared status row.
    // REQ: OA-DSP-078, OA-REG-019
    #[test]
    fn composed_reserved_status_headers_have_disjoint_renderer_bounds() {
        let mut session = new_surveillance();
        surveillance_begin(&mut session, SECOND_NS).expect("begin status frame");
        let frame = surveillance_finish(&mut session, None).expect("finish status frame");
        assert!(
            frame
                .safety_stats
                .expect("reserved safety accounting")
                .banner_lines
                > 0
        );
        assert_eq!(
            session.scope.view.proj.top_inset,
            regional_status_plan().expect("status plan").top_inset_px()
        );

        let msaw_marker = oa_display::core::alert_markers::AlertMarker {
            address: SPARSE_TEST_ADDRESS,
            lat_e7: oa_display::core::alert_markers::NO_POSITION_E7,
            lon_e7: oa_display::core::alert_markers::NO_POSITION_E7,
            state: oa_display::core::alert_markers::MarkerState::Warning,
            position_known: 0,
            reserved: [0; 2],
        };
        oa_display::core::alert_markers::append_alert_markers(
            &mut session.scope.list,
            &session.scope.view.proj,
            &[msaw_marker],
        )
        .expect("append synthetic MSAW presentation packet");
        session.overlay_base = Some(
            capture_overlay_base(&session.scope.list)
                .expect("manual MSAW fixture is part of the completed overlay base"),
        );
        let automation = crate::runtime::RegionalAutomationStatus {
            selected: crate::runtime::RegionalAutomationMode::Surveillance,
            effective: crate::runtime::EffectiveAutomationMode::Surveillance,
            degradation: crate::runtime::AutomationDegradation::None,
            fusion_off: true,
        };
        let operator_console = "C".repeat(128);
        let mode_text = crate::runtime::automation_status_label(automation);
        assert!(mode_text.len() <= 64);
        let final_marker = oa_display::core::alert_markers::FinalMonitorMarker {
            address: SPARSE_TEST_ADDRESS,
            lat_e7: oa_display::core::alert_markers::NO_POSITION_E7,
            lon_e7: oa_display::core::alert_markers::NO_POSITION_E7,
            severity: oa_display::core::alert_markers::FinalMonitorSeverity::ProtectionLost as u8,
            position_known: 0,
            reserved: [0; 2],
        };
        surveillance_present_controls_with_final_monitor_budget(
            &mut session,
            &oa_display::interaction::interaction_new(),
            mode_text,
            &operator_console,
            &[final_marker],
            true,
            oa_display::core::alert_markers::MAX_ALERT_MARKERS,
        )
        .expect("compose mode, both alerts, and compact safety headers");

        let list = &session.scope.list;
        let rows = 0..list.texts.start.len();
        let operator_rows =
            oa_display::status_strip::regional_operator_rows(mode_text, &operator_console)
                .expect("operator rows validate");
        let mut expected_operator_lines = vec![mode_text.to_owned()];
        expected_operator_lines.extend(
            operator_rows
                .console
                .get(..operator_rows.console_count)
                .expect("console row count is within its fixed buffer")
                .iter()
                .map(|row| oa_display::core::text::text_str(row).to_owned()),
        );
        let mode_rows: Vec<_> = rows
            .clone()
            .filter(|row| {
                expected_operator_lines
                    .iter()
                    .any(|line| text_at(list, *row) == line)
            })
            .collect();
        assert_eq!(mode_rows.len(), expected_operator_lines.len());
        let mode_bounds: Vec<_> = mode_rows
            .iter()
            .map(|row| one_line_bounds(list, *row).expect("operator text bounds"))
            .collect();
        let final_row = rows
            .clone()
            .find(|row| {
                text_at(list, *row).starts_with("FINAL ")
                    && text_at(list, *row).contains("PROTECTION LOST")
            })
            .expect("final-monitor protection-lost header remains present");
        let final_bounds = one_line_bounds(list, final_row).expect("final header bounds");
        let final_y = *list.texts.y.get(final_row).expect("final row y");
        let msaw_row = rows
            .clone()
            .find(|row| text_at(list, *row).starts_with("MSAW WARNING "))
            .expect("legacy synthetic MSAW count header remains present");
        assert!(
            list.texts.y.get(msaw_row).is_some_and(|y| *y < final_y),
            "MSAW header stays above final-monitor header"
        );
        let msaw = one_line_bounds(list, msaw_row).expect("MSAW summary header bounds");
        let plan = regional_status_plan().expect("status plan");
        let safety: Vec<_> = (0..2)
            .map(|index| {
                let placement = plan
                    .row(oa_display::core::status_strip::StatusStripRow::Safety(
                        index,
                    ))
                    .expect("reserved safety row");
                let anchor = placement.y_px() * 16;
                let row = rows
                    .clone()
                    .find(|row| list.texts.y.get(*row) == Some(&anchor))
                    .expect("actual safety summary occupies its planned row");
                one_line_bounds(list, row).expect("safety summary bounds")
            })
            .collect();
        assert!(safety.len() >= 2, "compact safety rows must be included");
        let all_rows: Vec<_> = mode_bounds
            .into_iter()
            .chain([msaw, final_bounds])
            .chain(safety)
            .collect();
        for (index, first) in all_rows.iter().enumerate() {
            for second in all_rows.iter().skip(index + 1) {
                assert_eq!(
                    overlap_area(*first, *second),
                    0,
                    "status text bounds overlap: {first:?} / {second:?}"
                );
            }
        }
    }

    /// The pixels of an empty frame of the session's scope as it is: the map, the rings, the
    /// legend and every layer built from the view.
    fn empty_frame_pixels(s: &mut Surveillance) -> (Vec<u8>, oa_display::core::scene::SceneStats) {
        let rows = oa_scope_replay::rows::RowStore::default();
        let calls = oa_scope_replay::rows::Callsigns::default();
        let info = oa_scope_replay::frame::replay_build(
            &mut s.scope,
            &rows,
            &calls,
            1_800_000_000_000_000_000,
            "view",
        )
        .expect("display list");
        oa_scope_replay::frame::replay_raster(&mut s.scope).expect("pixels");
        (s.scope.buf.clone(), info.scene)
    }

    // Derivation: a scope started at a view and one started at 180 NM and then given that view
    // hold the same view and draw the same scene and the same pixels, after a frame was drawn at
    // the old view first (so a cached background had to be given up). The views are the shortest
    // range, the longest, a centre moved to another place, and 180 again after them. The detailed
    // profile follows the range with its fix limit, as a run started there does.
    // REQ: OA-DSP-133
    #[test]
    fn a_scope_given_a_view_draws_what_a_scope_started_there_draws() {
        let start = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.map_layers = crate::cli::RegionalReviewView::ZauDetailed.map_layers();
        profile.fixes_to_view_range = true;
        let mut moved =
            surveillance_new_with_profile(review_map_model(), start, profile).expect("runtime");
        let _ = empty_frame_pixels(&mut moved);
        for (lat, lon, range) in [
            (410_000_000, -870_000_000, 1.0),
            (410_000_000, -870_000_000, 1000.0),
            (411_000_000, -869_000_000, 20.0),
            (410_000_000, -870_000_000, 180.0),
        ] {
            surveillance_set_view(&mut moved, lat, lon, range).expect("view");
            let cfg = SurveillanceConfig {
                centre_lat_e7: lat,
                centre_lon_e7: lon,
                range_nm: range,
            };
            let mut fresh = surveillance_new_with_profile(review_map_model(), cfg, profile)
                .expect("runtime at the view");
            assert_eq!(moved.scope.view, fresh.scope.view, "view at {range}");
            assert_eq!(moved.scope.view.fix_max_nm, range);
            assert_eq!(surveillance_view(&moved), (lat, lon, range));
            let (moved_pixels, moved_scene) = empty_frame_pixels(&mut moved);
            let (fresh_pixels, fresh_scene) = empty_frame_pixels(&mut fresh);
            assert_eq!(moved_scene, fresh_scene, "scene at {range}");
            assert!(moved_pixels == fresh_pixels, "pixels at {range}");
        }
    }

    // Derivation: a view the display cannot make (a range of 0.01 NM, a pole, a latitude past
    // 90 degrees, a range over 20000 NM) is refused with the view as it was; the check the
    // command makes before its record is the same refusal.
    // REQ: OA-DSP-133
    #[test]
    fn a_view_the_display_cannot_make_changes_nothing() {
        let start = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let mut s = surveillance_new(review_map_model(), start).expect("runtime");
        let before = s.scope.view;
        for (lat, lon, range) in [
            (410_000_000, -870_000_000, 0.01),
            (900_000_000, 0, 50.0),
            (910_000_000, 0, 50.0),
            (410_000_000, 1_900_000_000, 50.0),
            (410_000_000, -870_000_000, 20_001.0),
            (410_000_000, -870_000_000, f64::NAN),
        ] {
            assert!(surveillance_set_view(&mut s, lat, lon, range).is_err());
            assert_eq!(s.scope.view, before);
            assert_eq!(surveillance_view(&s), (410_000_000, -870_000_000, 180.0));
        }
    }

    // Derivation: FIXA and FIXB are the synthetic adaptation's two fixes, found by name; a name
    // the adaptation lacks, a lower case name and the empty name give none. A third point of the
    // name FIXB at another place makes that name ambiguous (two places), while one at the same
    // place (a navaid and its DME) is that place; an airport's runway end carries its airport and
    // is never a fix. The offset of nothing is the centre; 60 NM north is 1 degree less the
    // sphere's small difference; 60 NM east at 41 degrees is about 1.3 degrees of longitude and the
    // great circle that way bends 0.008 degrees south;
    // 2000 NM north of 41 degrees is a latitude in the 70s.
    // REQ: OA-DSP-133
    #[test]
    fn a_fix_is_found_by_name_and_an_offset_is_measured_from_the_centre() {
        let start = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let s = surveillance_new(crate::cli::synthetic_model().expect("model"), start)
            .expect("runtime");
        assert_eq!(
            surveillance_fix_position(&s, "FIXA"),
            Ok((410_000_000, -870_000_000))
        );
        assert_eq!(
            surveillance_fix_position(&s, "FIXB"),
            Ok((410_000_000, -850_000_000))
        );
        for name in ["FIXC", "fixa", "", "FIX"] {
            assert!(
                surveillance_fix_position(&s, name)
                    .unwrap_err()
                    .contains("is not a point of the adaptation"),
                "{name}"
            );
        }
        use oa_airspace::core::model::{self, point_kind};
        let mut model = crate::cli::synthetic_model().expect("model");
        let mut push = |ident: &str, region: &str, scope: Option<&str>, kind: u8, lat: i32| {
            let mut intern = |text: &str| {
                let index = model::StrIx::new(
                    u32::try_from(model.strings.offsets.len() - 1).expect("small index"),
                );
                model.strings.text.push_str(text);
                model
                    .strings
                    .offsets
                    .push(u32::try_from(model.strings.text.len()).expect("small string"));
                index
            };
            let (ident, region) = (intern(ident), intern(region));
            let scope = scope.map_or(model::StrIx::NONE, &mut intern);
            model.points.kind.push(kind);
            model.points.lat.push(lat);
            model.points.lon.push(-850_000_000);
            model.points.elev_ft.push(model::ELEV_NONE);
            model.points.ident.push(ident);
            model.points.alt_ident.push(model::StrIx::NONE);
            model.points.region.push(region);
            model.points.scope.push(scope);
            model.points.name.push(model::StrIx::NONE);
            for column in [
                &mut model.points.src_nasr,
                &mut model.points.src_cifp,
                &mut model.points.cls_b,
                &mut model.points.cls_c,
                &mut model.points.cls_d,
                &mut model.points.cls_e,
            ] {
                model::bit_push(column, false);
            }
            model::bit_push(&mut model.points.in_area, true);
        };
        push("FIXB", "K2", None, point_kind::FIX, 420_000_000);
        push("FIXC", "K1", None, point_kind::VOR, 430_000_000);
        push("FIXC", "K1", None, point_kind::DME, 430_000_000);
        push(
            "FIXD",
            "K1",
            Some("KAAA"),
            point_kind::THRESHOLD,
            440_000_000,
        );
        let many = surveillance_new(model, start).expect("runtime with more points");
        assert_eq!(
            surveillance_fix_position(&many, "FIXB").unwrap_err(),
            "FIXB names 2 different points of the adaptation"
        );
        assert_eq!(
            surveillance_fix_position(&many, "FIXC"),
            Ok((430_000_000, -850_000_000))
        );
        assert!(surveillance_fix_position(&many, "FIXD").is_err());
        assert_eq!(
            surveillance_fix_position(&many, "FIXA"),
            Ok((410_000_000, -870_000_000))
        );
        let moved = |north, east| surveillance_offset_centre(&s, north, east).expect("offset");
        assert_eq!(moved(0, 0), (410_000_000, -870_000_000));
        let (lat, lon) = moved(6_000, 0);
        assert!((419_900_000..=420_000_000).contains(&lat), "{lat}");
        assert!((lon + 870_000_000).abs() < 10, "{lon}");
        let (lat, lon) = moved(0, 6_000);
        assert!((lat - 410_000_000).abs() < 100_000, "{lat}");
        assert!((-857_500_000..=-856_500_000).contains(&lon), "{lon}");
        let (lat, _) = moved(200_000, 0);
        assert!((730_000_000..=760_000_000).contains(&lat), "{lat}");
        let (south, _) = moved(-6_000, 0);
        assert!((400_000_000..=400_100_000).contains(&south), "{south}");
    }

    // Derivation: each command resolves on the scope as it is, before any record: a range in the
    // limits is that range as a number; a step from 180 is 150 or 200; a centre at the pole, a
    // name the adaptation lacks and a viewing profile are each refused with their reason, and the
    // profile is refused whole (the switch itself leaves the profile and the style as they were).
    // REQ: OA-DSP-133
    #[test]
    fn a_command_is_resolved_on_the_scope_as_it_is_before_it_is_recorded() {
        use crate::liveview::{Resolved, ViewRequest};
        let start = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let mut s = surveillance_new(crate::cli::synthetic_model().expect("model"), start)
            .expect("runtime");
        let only_range = |nm| Resolved {
            range_nm: Some(nm),
            centre: None,
            profile: None,
        };
        assert_eq!(
            surveillance_resolve_view(&s, &ViewRequest::Range { nm: 90 }),
            Ok(only_range(90.0))
        );
        assert_eq!(
            surveillance_resolve_view(&s, &ViewRequest::RangeStep { inward: true }),
            Ok(only_range(150.0))
        );
        assert_eq!(
            surveillance_resolve_view(&s, &ViewRequest::RangeStep { inward: false }),
            Ok(only_range(200.0))
        );
        assert_eq!(
            surveillance_resolve_view(
                &s,
                &ViewRequest::CentreFix {
                    ident: *b"FIXB\0\0\0\0"
                }
            ),
            Ok(Resolved {
                range_nm: None,
                centre: Some((410_000_000, -850_000_000)),
                profile: None
            })
        );
        let pole = surveillance_resolve_view(
            &s,
            &ViewRequest::Centre {
                lat_e7: 900_000_000,
                lon_e7: 0,
            },
        );
        assert!(pole.unwrap_err().contains("the display refuses that view"));
        let before = (s.profile, s.scope.cfg.style);
        let profile = ViewRequest::Profile {
            pitch_um: 100,
            distance_mm: 600,
        };
        let refused = surveillance_resolve_view(&s, &profile).unwrap_err();
        assert!(refused.starts_with(
            "viewing profile not supported yet: rows that do not follow it: traffic notices"
        ));
        assert!(surveillance_set_profile(&mut s, 100, 600).is_err());
        assert!(surveillance_set_profile(&mut s, 0, 600).is_err());
        assert_eq!((s.profile, s.scope.cfg.style), before);
        assert!(!surveillance_profile_live());
    }

    // Mutation killed: ignoring the selected review map layers when the runtime creates its
    // actual scope scene.
    // REQ: OA-REG-019
    #[test]
    fn review_layer_profiles_change_the_runtime_scene_and_keep_boundaries_and_ifr_airports() {
        let cfg = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let mut overview_profile = DEFAULT_SURVEILLANCE_PROFILE;
        overview_profile.map_layers = crate::cli::RegionalReviewView::ZauOverview.map_layers();
        overview_profile.ifr_airports_only = true;
        let mut overview = surveillance_new_with_profile(review_map_model(), cfg, overview_profile)
            .expect("synthetic overview runtime");
        let empty_rows = oa_scope_replay::rows::RowStore::default();
        let no_callsigns = oa_scope_replay::rows::Callsigns::default();
        let overview_info = oa_scope_replay::frame::replay_build(
            &mut overview.scope,
            &empty_rows,
            &no_callsigns,
            1_800_000_000_000_000_000,
            "overview",
        )
        .expect("overview display list");
        assert_eq!(overview_info.scene.own_boundaries, 1);
        assert_eq!(overview_info.scene.neighbour_boundaries, 1);
        assert_eq!(overview_info.scene.airports, 1);
        assert_eq!(overview_info.scene.fixes, 0);
        assert_eq!(overview_info.scene.airway_legs, 0);
        assert_eq!(overview_info.scene.rings, 0);

        let mut detailed_profile = DEFAULT_SURVEILLANCE_PROFILE;
        detailed_profile.map_layers = crate::cli::RegionalReviewView::ZauDetailed.map_layers();
        detailed_profile.fixes_to_view_range = true;
        let mut detailed = surveillance_new_with_profile(review_map_model(), cfg, detailed_profile)
            .expect("synthetic detailed runtime");
        let detailed_info = oa_scope_replay::frame::replay_build(
            &mut detailed.scope,
            &empty_rows,
            &no_callsigns,
            1_800_000_000_000_000_000,
            "detailed",
        )
        .expect("detailed display list");
        assert_eq!(detailed_info.scene.own_boundaries, 1);
        assert_eq!(detailed_info.scene.neighbour_boundaries, 1);
        // At 180 NM, the existing 40-NM non-IFR airport threshold still hides 1AAA.
        assert_eq!(detailed_info.scene.airports, 1);
        assert!(detailed_info.scene.fixes > 0);
        assert!(detailed_info.scene.airway_legs > 0);
        assert!(detailed_info.scene.rings > 0);
        assert_eq!(detailed.scope.view.fix_max_nm, 180.0);

        let zoomed_cfg = SurveillanceConfig {
            range_nm: 20.0,
            ..cfg
        };
        let mut zoomed_overview =
            surveillance_new_with_profile(review_map_model(), zoomed_cfg, overview_profile)
                .expect("synthetic zoomed overview runtime");
        let zoomed_overview_info = oa_scope_replay::frame::replay_build(
            &mut zoomed_overview.scope,
            &empty_rows,
            &no_callsigns,
            1_800_000_000_000_000_000,
            "zoomed overview",
        )
        .expect("zoomed overview display list");
        assert_eq!(zoomed_overview_info.scene.airports, 1);
        assert_eq!(zoomed_overview_info.scene.fixes, 0);
        assert_eq!(zoomed_overview_info.scene.airway_legs, 0);
        assert_eq!(zoomed_overview_info.scene.rings, 0);

        let mut zoomed_detailed =
            surveillance_new_with_profile(review_map_model(), zoomed_cfg, detailed_profile)
                .expect("synthetic zoomed detailed runtime");
        let zoomed_detailed_info = oa_scope_replay::frame::replay_build(
            &mut zoomed_detailed.scope,
            &empty_rows,
            &no_callsigns,
            1_800_000_000_000_000_000,
            "zoomed detailed",
        )
        .expect("zoomed detailed display list");
        assert_eq!(zoomed_detailed_info.scene.airports, 2);
        assert!(zoomed_detailed_info.scene.fixes > 0);
        assert!(zoomed_detailed_info.scene.airway_legs > 0);
        assert!(zoomed_detailed_info.scene.rings > 0);

        let mut ord_profile = DEFAULT_SURVEILLANCE_PROFILE;
        ord_profile.map_layers = crate::cli::RegionalReviewView::OrdCentered.map_layers();
        let ord_config = SurveillanceConfig {
            centre_lat_e7: 411_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 60.0,
        };
        let mut ord = surveillance_new_with_profile(review_map_model(), ord_config, ord_profile)
            .expect("synthetic ORD runtime");
        let ord_info = oa_scope_replay::frame::replay_build(
            &mut ord.scope,
            &empty_rows,
            &no_callsigns,
            1_800_000_000_000_000_000,
            "ord",
        )
        .expect("ORD display list");
        // ORD keeps the existing 60-NM view threshold, so only the IFR airport and airway draw.
        assert_eq!(ord_info.scene.airports, 1);
        assert_eq!(ord_info.scene.fixes, 0);
        assert!(ord_info.scene.airway_legs > 0);
        assert_eq!(
            oa_display::core::scene::layers_flags(&ord_profile.map_layers),
            oa_display::core::scene::layers_flags(&oa_display::core::scene::layers_all())
        );
        assert!(!crate::cli::RegionalReviewView::OrdCentered.ifr_airports_only());
    }

    // Mutation killed: apply the fixed one-second TRACK thresholds to an explicitly configured
    // 4.8-second sensor cadence, or silently treat a genuinely lost feed as live.
    // REQ: OA-RWY-015
    #[test]
    fn track_feed_health_scales_only_with_explicit_expected_period() {
        fn track_state(surveillance: &Surveillance, period_ns: i64, time_ns: i64) -> FeedState {
            feed_statuses_with_track_period(surveillance, time_ns, period_ns)
                .expect("bounded TRACK health thresholds")
                .iter()
                .find(|feed| feed.name == *b"TRACK\0\0\0")
                .map(|feed| feed.state)
                .expect("TRACK feed is present")
        }
        let mut surveillance = new_surveillance();
        surveillance.track_measurement_seen_ns = Some(0);
        if let Some(flight_seen) = surveillance.seen.get_mut(1) {
            *flight_seen = Some(0);
        }

        assert_eq!(
            track_state(&surveillance, SECOND_NS, 3 * SECOND_NS),
            FeedState::Slow { age_ms: 3_000 }
        );
        assert_eq!(
            track_state(&surveillance, 4_800_000_000, 3 * SECOND_NS),
            FeedState::Live
        );
        assert_eq!(
            track_state(&surveillance, 4_800_000_000, 10 * SECOND_NS),
            FeedState::Slow { age_ms: 10_000 }
        );
        assert_eq!(
            track_state(&surveillance, 4_800_000_000, 24 * SECOND_NS),
            FeedState::Lost { age_ms: 24_000 }
        );
        let feeds = feed_statuses_with_track_period(&surveillance, 7_800_000_000, 4_800_000_000)
            .expect("bounded feed statuses");
        assert_eq!(
            feeds.get(1).map(|feed| feed.state),
            Some(FeedState::Lost { age_ms: 7_800 })
        );

        surveillance.track_down = true;
        assert_eq!(
            track_state(&surveillance, 4_800_000_000, SECOND_NS),
            FeedState::Lost { age_ms: 1_000 }
        );
        assert!(feed_statuses_with_track_period(&surveillance, SECOND_NS, i64::MAX).is_err());
    }

    // Mutation killed: using fixed legacy dimensions after a review profile is
    // selected, or accepting dimensions beyond the display pixel/stride bounds.
    // REQ: OA-REG-019
    #[test]
    fn review_profile_dimensions_flow_into_replay_frame_spec_and_invalid_sizes_refuse() {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.frame_width = REVIEW_FRAME_WIDTH;
        profile.frame_height = REVIEW_FRAME_HEIGHT;
        let surveillance = surveillance_new_with_profile(test_model(), test_config(100.0), profile)
            .expect("bounded review raster profile");
        let spec = surveillance_frame_spec(&surveillance).expect("replay frame geometry");
        assert_eq!(
            (spec.width, spec.height),
            (REVIEW_FRAME_WIDTH, REVIEW_FRAME_HEIGHT)
        );

        let mut invalid_profile = DEFAULT_SURVEILLANCE_PROFILE;
        invalid_profile.frame_width = u32::MAX;
        assert!(
            surveillance_new_with_profile(test_model(), test_config(100.0), invalid_profile,)
                .is_err()
        );
    }

    fn position(receipt_ns: i64, source_ns: i64, address: u32, sequence: u64) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns,
            sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: crate::input::Identity {
                flight_gufi: 1,
                aircraft_address: address,
            },
            centre: *b"TEST",
            kind: EventKind::Position {
                latitude_e7: 410_000_000,
                longitude_e7: -870_000_000,
                altitude_ft: Some(20_000),
                east_mmps: 10_000,
                north_mmps: 0,
                vertical_rate_fpm: Some(0),
                track_callsign: None,
                accuracy: crate::input::PositionAccuracy::FIXED_10M,
                squawk: None,
            },
        }
    }

    fn seed_confirmed_tracks(
        s: &mut Surveillance,
        addresses: &[u32],
    ) -> Result<SurveillanceFrame, String> {
        let mut sequence = 0u64;
        let mut latest = None;
        for time in [SECOND_NS, 2 * SECOND_NS] {
            surveillance_begin(s, time)?;
            for address in addresses.iter().copied() {
                sequence = sequence.checked_add(1).ok_or("sequence overflow")?;
                let mut event = position(time, time, address, sequence);
                event.identity.flight_gufi = u128::from(address);
                surveillance_event(s, &event)?;
            }
            latest = Some(surveillance_finish(s, None)?);
        }
        latest.ok_or_else(|| "confirmed-track fixture produced no frame".into())
    }

    /// `position` with its longitude, eastward speed and altitude replaced.
    fn position_with(
        receipt_ns: i64,
        address: u32,
        sequence: u64,
        longitude_e7: i32,
        east_mmps: i32,
        altitude_ft: Option<i32>,
    ) -> NormalizedEvent {
        let mut event = position(receipt_ns, receipt_ns, address, sequence);
        event.identity.flight_gufi = u128::from(address);
        if let EventKind::Position {
            longitude_e7: lon,
            east_mmps: east,
            altitude_ft: altitude,
            vertical_rate_fpm,
            ..
        } = &mut event.kind
        {
            *lon = longitude_e7;
            *east = east_mmps;
            *altitude = altitude_ft;
            *vertical_rate_fpm = altitude_ft.map(|_| 0);
        }
        event
    }

    /// The time between the frames of the level bust runs: three updates take 16 s, over the 15 s the level
    /// rule needs (ICAO Doc 4444 8.5.5.2.5).
    const ALT_STEP_NS: i64 = 8 * SECOND_NS;

    /// Runs one track through `steps` frames 8 s apart, each with its reported altitude and
    /// the assigned altitude its flight has then; returns, for each frame, the tracker's altitude,
    /// the count of deviation tracks and whether an `ALT` tag row is on the scope.
    fn run_alt_conform(steps: &[(i32, Option<i32>)]) -> Result<Vec<(i32, u32, bool)>, String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = new_surveillance();
        let assigned = std::cell::Cell::new(None);
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: assigned.get(),
                interim_ft: None,
                owner_unit: None,
            })
        };
        let mut out = Vec::new();
        let mut previous = steps.first().map_or(0, |step| step.0);
        for (index, &(altitude, assign)) in steps.iter().enumerate() {
            let time = ALT_STEP_NS * i64::try_from(index + 1).map_err(|_| "step")?;
            assigned.set(assign);
            surveillance_begin(&mut s, time)?;
            let mut event = position_with(
                time,
                0x123456,
                u64::try_from(index + 1).map_err(|_| "step")?,
                -870_000_000,
                10_000,
                Some(altitude),
            );
            // The reported climb or descent rate, so the tracker follows a change of level.
            if let EventKind::Position {
                vertical_rate_fpm, ..
            } = &mut event.kind
            {
                *vertical_rate_fpm = Some((altitude - previous) * 60);
            }
            previous = altitude;
            surveillance_event(&mut s, &event)?;
            let frame = surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?;
            let tracked = frame.tracks.first().map_or(NONE_I32, |t| t.altitude_ft);
            let count = frame
                .traffic_stats
                .ok_or("scope not rendered")?
                .altitude_deviation_tracks;
            let tag = (0..s.scope.list.texts.layer.len())
                .any(|row| text_at(&s.scope.list, row).contains("ALT"));
            out.push((tracked, count, tag));
        }
        Ok(out)
    }

    // A flight assigned FL300, level, then 400 ft high for the hold: the tag and the count show,
    // and clear on its return.
    // REQ: OA-DSP-118
    #[test]
    fn a_level_bust_shows_the_alt_tag_and_is_counted_until_the_track_returns() -> Result<(), String>
    {
        let a = Some(30_000);
        let mut steps = vec![(30_000, a); 5];
        steps.extend([
            (30_100, a),
            (30_200, a),
            (30_300, a),
            (30_400, a),
            (30_400, a),
            (30_400, a),
        ]);
        steps.extend([
            (30_300, a),
            (30_200, a),
            (30_100, a),
            (30_000, a),
            (30_000, a),
            (30_000, a),
        ]);
        let got = run_alt_conform(&steps)?;
        assert!(got[..5].iter().all(|r| r.1 == 0 && !r.2), "{got:?}");
        assert!(got.iter().any(|r| r.1 == 1 && r.2), "{got:?}");
        assert!(got.iter().all(|r| (r.1 == 1) == r.2), "count and tag agree");
        let last = got.last().ok_or("no frames")?;
        assert_eq!((last.1, last.2), (0, false), "cleared on return: {got:?}");
        Ok(())
    }

    /// A source that gives every track the one route, 5 degrees north of the test track's
    /// latitude (about 555 km off it), or the same latitude when `on_route`.
    struct TestRoutes {
        on_route: bool,
        associated: bool,
    }

    impl crate::route_conform::RouteSource for TestRoutes {
        fn associated(&mut self, _: u32) -> bool {
            self.associated
        }
        fn route(
            &mut self,
            _: u32,
            scratch: &mut Vec<oa_route_conform::LatLon>,
        ) -> crate::route_conform::RouteAssoc {
            let lat = if self.on_route { 41.0 } else { 46.0 };
            for lon in [-88.0, -86.0] {
                if let Ok(point) = oa_route_conform::LatLon::new(lat, lon) {
                    scratch.push(point);
                }
            }
            crate::route_conform::RouteAssoc::Route { version: 1 }
        }
    }

    /// Runs one track through `frames` frames a second apart with the route conformance given by
    /// `setup` (or off) and `routes`; returns, for each frame, whether an `RTE` tag row and a
    /// `ROUTE ALERTS` strip line are on the scope, and the text of the strip's route lines.
    fn run_route_conform(
        setup: Option<crate::route_conform::RouteConformSetup>,
        mut routes: TestRoutes,
        frames: usize,
    ) -> Result<Vec<(bool, Vec<String>)>, String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = new_surveillance();
        if let Some(setup) = setup {
            surveillance_enable_route_conform(&mut s, setup)?;
        }
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        let mut out = Vec::new();
        for index in 0..frames {
            let time = SECOND_NS * i64::try_from(index + 1).map_err(|_| "step")?;
            surveillance_begin(&mut s, time)?;
            let event = position_with(
                time,
                0x123456,
                u64::try_from(index + 1).map_err(|_| "step")?,
                -870_000_000,
                10_000,
                Some(20_000),
            );
            surveillance_event(&mut s, &event)?;
            surveillance_finish_with_route_conform(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
                Some(&mut routes),
            )?;
            let rows: Vec<&str> = (0..s.scope.list.texts.layer.len())
                .map(|row| text_at(&s.scope.list, row))
                .collect();
            let tag = rows
                .iter()
                .any(|row| row.split(' ').any(|word| word == "RTE"));
            let lines = rows
                .iter()
                .filter(|row| row.starts_with("RTE ") || row.contains("ROUTE CHECK"))
                .map(|row| (*row).to_owned())
                .collect();
            out.push((tag, lines));
        }
        Ok(out)
    }

    fn route_setup(work_cap: u16) -> crate::route_conform::RouteConformSetup {
        crate::route_conform::RouteConformSetup {
            limit_mm: 1_000_000,
            raise_after: 2,
            clear_after: 2,
            gap_s: 600,
            work_cap,
        }
    }

    // A flight 555 km off its cleared route shows the tag from the second update, with the alert
    // count on the strip; a run without the settings shows neither and a flight on its route
    // shows no tag and no line.
    // REQ: OA-DSP-126, OA-FLT-062
    #[test]
    fn a_route_deviation_shows_the_rte_tag_and_the_status_lines_and_a_run_without_the_settings_shows_neither(
    ) -> Result<(), String> {
        let off = TestRoutes {
            on_route: false,
            associated: true,
        };
        let got = run_route_conform(Some(route_setup(4)), off, 6)?;
        let tags: Vec<bool> = got.iter().map(|row| row.0).collect();
        // The tracker confirms the track after a few frames; from then on the tag stays.
        let first = tags.iter().position(|tag| *tag).ok_or("no tag")?;
        assert!(first >= 1, "{tags:?}");
        assert!(tags[first..].iter().all(|tag| *tag), "{tags:?}");
        assert!(
            got[first].1.iter().any(|line| line == "RTE 123456"),
            "{:?}",
            got[first]
        );
        let none = run_route_conform(
            None,
            TestRoutes {
                on_route: false,
                associated: true,
            },
            6,
        )?;
        assert!(
            none.iter().all(|row| !row.0 && row.1.is_empty()),
            "{none:?}"
        );
        let on = run_route_conform(
            Some(route_setup(4)),
            TestRoutes {
                on_route: true,
                associated: true,
            },
            6,
        )?;
        assert!(on.iter().all(|row| !row.0), "{on:?}");
        assert!(on.iter().all(|row| row.1.is_empty()), "{on:?}");
        // No association: never judged, never a tag.
        let loose = run_route_conform(
            Some(route_setup(4)),
            TestRoutes {
                on_route: false,
                associated: false,
            },
            6,
        )?;
        assert!(loose.iter().all(|row| !row.0), "{loose:?}");
        Ok(())
    }

    // At the strip's width the route lines, joined as the row joins them, fit with the longest
    // names and counts, and what the lead lines leave is respected; no name is cut.
    // REQ: OA-DSP-126
    #[test]
    fn the_route_lines_fit_the_track_loss_row_at_its_width_with_the_longest_names() {
        let max = regional_status_plan()
            .unwrap()
            .row(oa_display::core::status_strip::StatusStripRow::TrackLoss)
            .unwrap()
            .max_chars();
        let status = crate::route_conform::RouteStatus {
            raised: ["ABCDEFGH", "IJKLMNOP", "QRSTUVWX", "YZ012345", "6789ABCD"]
                .map(String::from)
                .to_vec(),
            changed: vec!["ABCDEFGH".to_owned(), "IJKLMNOP".to_owned()],
            put_off: 99_999,
        };
        let lead = log_stopped_text(999_999).len() + 3;
        for room in [max, max - lead] {
            let lines = status.lines(room);
            assert_eq!(lines.len(), 3);
            assert!(lines.join(" | ").len() <= room, "{room}: {lines:?}");
            for name in status.raised.iter().chain(&status.changed) {
                for line in &lines {
                    // A name is whole or absent.
                    assert!(
                        !line.contains(&name[..name.len() - 1]) || line.contains(name.as_str()),
                        "{line}"
                    );
                }
            }
            assert!(lines[0].starts_with("RTE "), "{lines:?}");
        }
    }

    // The setup is checked against the profile's track capacity when it is turned on: a gap below
    // the round-robin period is refused by name and a second turn-on is refused.
    // REQ: OA-FLT-062
    #[test]
    fn the_route_conformance_is_refused_at_startup_by_name_and_turned_on_once() -> Result<(), String>
    {
        let mut s = new_surveillance();
        let tracks = s.profile.max_tracks;
        let cap = 1;
        let period = u32::try_from(tracks).map_err(|_| "tracks")?;
        let short = crate::route_conform::RouteConformSetup {
            gap_s: period - 1,
            ..route_setup(cap)
        };
        let refusal = surveillance_enable_route_conform(&mut s, short)
            .err()
            .ok_or("a gap below the period is refused")?;
        assert!(refusal.contains("--route-max-gap-s"), "{refusal}");
        assert!(!route_conform_enabled(&s));
        let exact = crate::route_conform::RouteConformSetup {
            gap_s: period,
            ..route_setup(cap)
        };
        surveillance_enable_route_conform(&mut s, exact)?;
        assert!(route_conform_enabled(&s));
        let again = surveillance_enable_route_conform(&mut s, exact)
            .err()
            .ok_or("a second turn-on is refused")?;
        assert!(again.contains("already on"), "{again}");
        Ok(())
    }

    /// Runs the level bust track of [`run_alt_conform`] at longitude `lon_e7` and returns, for each
    /// frame, whether the tag row `ALT` alone is on the scope and the strip lines that start `ALT `.
    fn run_alt_strip(lon_e7: i32, steps: &[i32]) -> Result<Vec<(bool, Vec<String>)>, String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = new_surveillance();
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: Some(30_000),
                interim_ft: None,
                owner_unit: None,
            })
        };
        let mut out = Vec::new();
        let mut previous = steps.first().copied().unwrap_or(0);
        for (index, &altitude) in steps.iter().enumerate() {
            let time = ALT_STEP_NS * i64::try_from(index + 1).map_err(|_| "step")?;
            surveillance_begin(&mut s, time)?;
            let mut event = position_with(
                time,
                0x123456,
                u64::try_from(index + 1).map_err(|_| "step")?,
                lon_e7,
                10_000,
                Some(altitude),
            );
            if let EventKind::Position {
                vertical_rate_fpm, ..
            } = &mut event.kind
            {
                *vertical_rate_fpm = Some((altitude - previous) * 60);
            }
            previous = altitude;
            surveillance_event(&mut s, &event)?;
            surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?;
            let rows: Vec<&str> = (0..s.scope.list.texts.layer.len())
                .map(|row| text_at(&s.scope.list, row))
                .collect();
            let lines = rows
                .iter()
                .filter(|row| row.starts_with("ALT "))
                .map(|row| (*row).to_owned())
                .collect();
            out.push((rows.contains(&"ALT"), lines));
        }
        Ok(out)
    }

    // The level bust alert names its aircraft on the track-loss row from the frame it is raised
    // until the track returns, with the block drawn and with none drawn (a track off the map),
    // and a frame without the alert has no such line.
    // REQ: OA-DSP-118
    #[test]
    fn a_level_bust_names_its_aircraft_on_the_strip_with_or_without_a_block() -> Result<(), String>
    {
        let mut steps = vec![30_000; 5];
        steps.extend([30_100, 30_200, 30_300, 30_400, 30_400, 30_400]);
        steps.extend([30_300, 30_200, 30_100, 30_000, 30_000, 30_000]);
        let drawn = run_alt_strip(-870_000_000, &steps)?;
        let first = drawn.iter().position(|row| row.0).ok_or("no tag")?;
        let last = drawn.iter().rposition(|row| row.0).ok_or("no tag")?;
        for (index, row) in drawn.iter().enumerate() {
            let on = (first..=last).contains(&index);
            assert_eq!(row.0, on, "{index}");
            let want: Vec<String> = on.then(|| "ALT 123456".to_owned()).into_iter().collect();
            assert_eq!(row.1, want, "{index}");
        }
        // Off the map no block is drawn, so no tag row; the strip still names the aircraft, in the
        // same frames.
        let hidden = run_alt_strip(1_000_000_000, &steps)?;
        assert!(hidden.iter().all(|row| !row.0), "{hidden:?}");
        let named: Vec<bool> = hidden.iter().map(|row| !row.1.is_empty()).collect();
        let shown: Vec<bool> = drawn.iter().map(|row| !row.1.is_empty()).collect();
        assert_eq!(named, shown);
        // Level all the way: never a line.
        let level = run_alt_strip(-870_000_000, &[30_000; 8])?;
        assert!(level.iter().all(|row| !row.0 && row.1.is_empty()));
        Ok(())
    }

    // The row's exact text for 1, 3, 4 and 5 aircraft, beside the route lines, behind a lead
    // line and at the row's width: whole names only, the put-off count whole, ALT before RTE.
    // REQ: OA-DSP-118, OA-DSP-126
    #[test]
    fn the_alt_line_is_exact_before_the_rte_line_and_fits_the_row() {
        let names = |n: usize| -> Vec<String> {
            ["UAL12", "AAL345", "DAL8", "SWA9", "N123AB"]
                .iter()
                .take(n)
                .map(|name| (*name).to_owned())
                .collect()
        };
        let none = crate::route_conform::RouteStatus::default();
        let lines = |n: usize, room: usize| none.lines_with(&names(n), room);
        assert!(lines(0, 96).is_empty());
        assert_eq!(lines(1, 96), ["ALT UAL12"]);
        assert_eq!(lines(3, 96), ["ALT UAL12 AAL345 DAL8"]);
        assert_eq!(lines(4, 96), ["ALT UAL12 AAL345 DAL8 +1"]);
        assert_eq!(lines(5, 96), ["ALT UAL12 AAL345 DAL8 +2"]);
        // Whole names at the edge.
        assert_eq!(lines(3, 21), ["ALT UAL12 AAL345 DAL8"]);
        assert_eq!(lines(3, 20), ["ALT UAL12 AAL345 +1"]);
        assert_eq!(lines(3, 11), ["ALT +3"]);
        // Beside route alerts, ALT first; the put-off count is whole.
        let both = crate::route_conform::RouteStatus {
            raised: names(2),
            changed: vec!["DAL8".to_owned()],
            put_off: 12,
        };
        assert_eq!(
            both.lines_with(&names(5), 200),
            [
                "ALT UAL12 AAL345 DAL8 +2",
                "RTE UAL12 AAL345",
                "RTE ENDED DAL8 ROUTE CHANGED",
                "ROUTE CHECK 12 PUT OFF"
            ]
        );
        let max = regional_status_plan()
            .unwrap()
            .row(oa_display::core::status_strip::StatusStripRow::TrackLoss)
            .unwrap()
            .max_chars();
        let lead = log_stopped_text(999_999).len() + 3;
        for room in [max, max - lead] {
            let row = both.lines_with(&names(5), room);
            assert_eq!(row.len(), 4, "{room}: {row:?}");
            assert!(row.join(" | ").len() <= room, "{room}: {row:?}");
            assert!(row[0].starts_with("ALT "), "{row:?}");
            assert_eq!(row[3], "ROUTE CHECK 12 PUT OFF");
        }
    }

    // A new assignment clears the tag at once: the track that was high is judged anew against it.
    // REQ: OA-DSP-118
    #[test]
    fn a_new_assignment_clears_the_alt_tag() -> Result<(), String> {
        let a = Some(30_000);
        let mut steps = vec![(30_000, a); 6];
        steps.extend([
            (30_100, a),
            (30_200, a),
            (30_300, a),
            (30_400, a),
            (30_400, a),
        ]);
        steps.extend([(30_400, a), (30_400, a)]);
        let before = run_alt_conform(&steps)?;
        let shown = before.iter().filter(|r| r.2).count();
        assert!(shown > 0, "the setup shows the tag: {before:?}");
        // The same track, assigned FL304 from the frame the tag first showed.
        let first = before.iter().position(|r| r.2).ok_or("no tag")?;
        for step in steps.iter_mut().skip(first) {
            step.1 = Some(30_400);
        }
        let after = run_alt_conform(&steps)?;
        assert!(after[..first].iter().all(|r| !r.2));
        assert!(after[first..].iter().all(|r| r.1 == 0 && !r.2), "{after:?}");
        Ok(())
    }

    // A climb to a new assignment is never alerted, however far from it the track is.
    // REQ: OA-DSP-118
    #[test]
    fn a_climb_to_a_new_assignment_shows_no_alt_tag() -> Result<(), String> {
        let old = Some(30_000);
        let new = Some(32_000);
        let mut steps = vec![(30_000, old); 5];
        // Cleared to FL320 and climbing 100 ft a second: 200 to 2,000 ft below it all the way.
        steps.extend((1..=20).map(|k| (30_000 + 100 * k, new)));
        steps.extend([(32_000, new); 4]);
        let got = run_alt_conform(&steps)?;
        assert!(got.iter().all(|r| r.1 == 0 && !r.2), "{got:?}");
        Ok(())
    }

    // Kills refusing the whole frame because a symbol-only target has no data block, and
    // dropping an altitude-unknown aircraft from the scope.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn a_no_altitude_track_renders_its_symbol_without_a_data_block() -> Result<(), String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = new_surveillance();
        // 0x123456 has no altitude and no flight view: SymbolOnly. 0x123457 has 20,000 ft:
        // AltitudeOnly. Both at the same point, so their blocks would overlap if both existed.
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: if track.altitude_ft == NONE_I32 {
                    TrafficBlockDetail::SymbolOnly
                } else {
                    TrafficBlockDetail::AltitudeOnly
                },
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        let mut sequence = 0u64;
        let mut latest = None;
        for time in [SECOND_NS, 2 * SECOND_NS] {
            surveillance_begin(&mut s, time)?;
            for (address, altitude) in [(0x123456, None), (0x123457, Some(20_000))] {
                sequence += 1;
                let event = position_with(time, address, sequence, -870_000_000, 10_000, altitude);
                surveillance_event(&mut s, &event)?;
            }
            latest = Some(surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?);
        }
        let frame = latest.ok_or("no frame")?;
        // Two confirmed tracks, both displayed; the frame was not refused.
        assert_eq!(frame.tracks.len(), 2);
        assert_eq!(frame.displayed, 2);
        let no_alt = frame
            .tracks
            .iter()
            .position(|track| track.address == 0x123456)
            .ok_or("no-altitude track missing")?;
        assert_eq!(frame.tracks[no_alt].altitude_ft, NONE_I32);
        assert_eq!(frame.flags[no_alt] & O_HAS_ALT, 0);
        // 1 symbol-only target and 1 altitude-only block.
        let traffic = frame.traffic_stats.ok_or("scope not rendered")?;
        assert_eq!(traffic.symbol_only_targets, 1);
        assert_eq!(traffic.altitude_only_blocks, 1);
        assert_eq!(traffic.full_blocks, 0);
        // No ground report and no other doubt: the symbol-only target has no tag to show, so no
        // block at all.
        assert_eq!(s.symbol_only_targets, vec![0x123456]);
        // Block-layer text: the one altitude-only block, 20,000 ft drawn as "200", the `CA` tag
        // above each block of the open conflict pair (the two aircraft are one pair), and the
        // status line that shares the layer. The symbol-only target contributes no row.
        let block_texts: Vec<&str> = (0..s.scope.list.texts.layer.len())
            .filter(|&row| s.scope.list.texts.layer.get(row) == Some(&LAYER_BLOCK))
            .map(|row| text_at(&s.scope.list, row))
            .collect();
        assert_eq!(block_texts.len(), 4, "{block_texts:?}");
        assert_eq!(block_texts.iter().filter(|text| **text == "200").count(), 1);
        assert_eq!(block_texts.iter().filter(|text| **text == "CA").count(), 2);
        assert!(block_texts
            .iter()
            .all(|text| ["200", "CA"].contains(text) || text.starts_with("REGIONAL RESEARCH")));
        Ok(())
    }

    // A Full or AltitudeOnly target with no block is still an error; only a symbol-only one may
    // lack it.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn a_missing_block_is_an_error_unless_the_target_is_symbol_only() {
        use oa_display::core::list::{list_new, ListCaps};
        use oa_display::core::project::projection_new;
        use oa_display::core::traffic::{
            targets_new, targets_push, Target, IDENT_UNKNOWN, NO_IDENT, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(1).expect("one target slot");
        targets_push(
            &mut targets,
            &Target {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                alt_ft: NONE_I32,
                addr: 0x123456,
                ident_age_s: u32::MAX,
                r95_m: f32::NAN,
                trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
                callsign: *b"\0\0\0\0\0\0\0\0",
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: NO_IDENT,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_UNKNOWN,
            },
        )
        .expect("well-formed target");
        let list = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        })
        .expect("empty display list");
        let columns = targets_columns(&targets);
        // Not listed symbol-only: the missing block is an error.
        assert_eq!(
            collect_block_groups(
                &list,
                &projection,
                &columns,
                &[],
                &spans_by_pitch(&list, &projection, &columns)
            )
            .err()
            .as_deref(),
            Some("displayed target has no corresponding data block")
        );
        // Another address listed symbol-only does not excuse this target.
        assert!(collect_block_groups(
            &list,
            &projection,
            &columns,
            &[0x123457],
            &spans_by_pitch(&list, &projection, &columns)
        )
        .is_err());
        // Listed symbol-only: no block expected, no group.
        let groups = collect_block_groups(
            &list,
            &projection,
            &columns,
            &[0x123456],
            &spans_by_pitch(&list, &projection, &columns),
        )
        .expect("symbol-only target needs no block");
        assert!(groups.is_empty());
    }

    // An altitude-unknown track and an altitude-known track converging horizontally inside the CA
    // volume raise an alert flagged alt-unknown: tested horizontally only, never excluded.
    // REQ: OA-CA-006, OA-CA-021
    #[test]
    fn a_no_altitude_track_converging_with_a_known_one_raises_an_alt_unknown_alert(
    ) -> Result<(), String> {
        let mut s = new_surveillance();
        // 0x123456 (no altitude) flies east at 100 m/s from -87.0000 deg; 0x123457 (20,000 ft)
        // flies west at 100 m/s from 0.02 deg east of it (200_000 e7-degrees, 0.02 * 84,016
        // m/deg at 41 N = 1,680 m). One second on, each has moved 100 m = 100 / 84,016 deg
        // = 0.00119 deg = 11_900 e7-degrees, so the gap is 188_200 e7-degrees = 1,581 m and
        // closing at 200 m/s: inside any CA horizontal volume of several NM.
        let mut latest = None;
        for (second, (west_lon, east_lon)) in
            [(-870_000_000, -869_800_000), (-869_988_100, -869_811_900)]
                .into_iter()
                .enumerate()
        {
            let time = (second as i64 + 1) * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            surveillance_event(
                &mut s,
                &position_with(
                    time,
                    0x123456,
                    2 * second as u64 + 1,
                    west_lon,
                    100_000,
                    None,
                ),
            )?;
            surveillance_event(
                &mut s,
                &position_with(
                    time,
                    0x123457,
                    2 * second as u64 + 2,
                    east_lon,
                    -100_000,
                    Some(20_000),
                ),
            )?;
            latest = Some(surveillance_finish(&mut s, None)?);
        }
        let frame = latest.ok_or("no frame")?;
        assert_eq!(frame.tracks.len(), 2);
        let alert = frame
            .ca_open
            .iter()
            .find(|alert| (alert.addr_a, alert.addr_b) == (0x123456, 0x123457))
            .ok_or("the altitude-unknown pair was excluded from conflict alert")?;
        assert_eq!(alert.flags & oa_ca::AF_ALT_UNKNOWN, oa_ca::AF_ALT_UNKNOWN);
        // One pair this cycle, and it was the altitude-unknown one.
        assert_eq!(frame.ca_stats.alt_unknown_pairs, 1);
        Ok(())
    }

    fn ground(receipt_ns: i64, source_ns: i64, address: u32, sequence: u64) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns,
            sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: crate::input::Identity {
                flight_gufi: 0,
                aircraft_address: address,
            },
            centre: *b"TEST",
            kind: EventKind::Ground,
        }
    }

    fn track_feed_state(receipt_ns: i64, available: bool, sequence: u64) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns: receipt_ns,
            sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: crate::input::Identity {
                flight_gufi: 0,
                aircraft_address: 0,
            },
            centre: *b"TEST",
            kind: EventKind::FeedState {
                available,
                reason: 1,
            },
        }
    }

    // Kills moving the declared-outage boundary: the live-track list is kept for a gap over a
    // minute and only then, and the gap is the later frame minus the earlier one.
    // REQ: OA-REG-018
    #[test]
    fn a_declared_outage_gap_keeps_the_live_list_only_beyond_a_minute() -> Result<(), String> {
        for (gap_s, kept) in [(59_i64, false), (60, false), (61, true), (120, true)] {
            let mut s = new_surveillance();
            surveillance_begin(&mut s, 10 * SECOND_NS)?;
            surveillance_event(&mut s, &track_feed_state(10 * SECOND_NS, false, 1))?;
            surveillance_finish(&mut s, None)?;
            assert!(s.outage_tracks.is_none());
            let next = (10 + gap_s) * SECOND_NS;
            assert_eq!(surveillance_begin_refusal(&s, next), Ok(()));
            surveillance_begin(&mut s, next)?;
            assert_eq!(s.outage_tracks.is_some(), kept, "gap {gap_s} s");
        }
        // A gap over a minute with no declared outage is refused, one of exactly a minute is not.
        let mut s = new_surveillance();
        surveillance_begin(&mut s, 10 * SECOND_NS)?;
        surveillance_finish(&mut s, None)?;
        assert_eq!(surveillance_begin_refusal(&s, 70 * SECOND_NS), Ok(()));
        assert_eq!(
            surveillance_begin_refusal(&s, 71 * SECOND_NS).unwrap_err(),
            "frame gap must be positive and at most 60 seconds"
        );
        Ok(())
    }

    // Kills defaulting ground to airborne, timestamp-only ordering, and clearing ground on
    // tracker refilter. A source-newer
    // ordinary POS clears GROUND, while an older late replay cannot roll the order back.
    // REQ: OA-REG-002
    #[test]
    fn later_ground_timestamp_survives_stale_ground_and_controls_ca_consumer() -> Result<(), String>
    {
        let mut s = new_surveillance();
        let addresses = [0x123456, 0x123457];
        let [addr_a, addr_b] = addresses;
        let frame = seed_confirmed_tracks(&mut s, &addresses)?;
        assert!(frame
            .ca_open
            .iter()
            .any(|alert| { (alert.addr_a, alert.addr_b) == (addr_a, addr_b) }));

        let receipt_ns = 3 * SECOND_NS;
        let ground_newer_ns = receipt_ns - 100_000_000;
        let position_between_ns = receipt_ns - 150_000_000;
        let ground_older_ns = receipt_ns - 200_000_000;
        surveillance_begin(&mut s, receipt_ns)?;
        surveillance_event(&mut s, &ground(receipt_ns, ground_newer_ns, addr_a, 5))?;
        surveillance_event(&mut s, &ground(receipt_ns, ground_older_ns, addr_a, 6))?;
        let mut between = position(receipt_ns, position_between_ns, addr_a, 7);
        between.identity.flight_gufi = u128::from(addr_a);
        surveillance_event(&mut s, &between)?;
        let grounded = surveillance_finish(&mut s, None)?;
        assert_eq!(grounded.ground_transitions_stale, 1);
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, addr_a, receipt_ns),
            oa_ca::ON_GROUND
        );
        assert_eq!(
            grounded
                .tracks
                .iter()
                .find(|track| track.address == addr_a)
                .map(|track| track.newest_source_ns),
            Some(position_between_ns)
        );
        assert!(!grounded
            .ca_open
            .iter()
            .any(|alert| { (alert.addr_a, alert.addr_b) == (addr_a, addr_b) }));
        assert!(grounded
            .ca_closed
            .iter()
            .any(|alert| { (alert.addr_a, alert.addr_b) == (addr_a, addr_b) }));

        // This late replay is older than the accepted GROUND order. A tracker refilter must not
        // erase causal ground state merely because it rebuilds the positional filter.
        let replay_receipt_ns = 4 * SECOND_NS;
        surveillance_begin(&mut s, replay_receipt_ns)?;
        let mut late_position = position(replay_receipt_ns, SECOND_NS + SECOND_NS / 2, addr_a, 8);
        late_position.identity.flight_gufi = u128::from(addr_a);
        surveillance_event(&mut s, &late_position)?;
        let replayed = surveillance_finish(&mut s, None)?;
        assert!(replayed.tracker_stats.refiltered > grounded.tracker_stats.refiltered);
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, addr_a, replay_receipt_ns),
            oa_ca::ON_GROUND
        );

        let later_receipt_ns = 5 * SECOND_NS;
        let later_source_ns = later_receipt_ns - 100_000_000;
        surveillance_begin(&mut s, later_receipt_ns)?;
        for (sequence, address) in [(9, addr_a), (10, addr_b)] {
            let mut event = position(later_receipt_ns, later_source_ns, address, sequence);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event)?;
        }
        let resumed = surveillance_finish(&mut s, None)?;
        assert_eq!(
            resumed
                .tracks
                .iter()
                .find(|track| track.address == addr_a)
                .map(|track| track.newest_source_ns),
            Some(later_source_ns)
        );
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, addr_a, later_receipt_ns),
            oa_ca::GROUND_UNKNOWN
        );
        assert!(resumed
            .ca_open
            .iter()
            .any(|alert| { (alert.addr_a, alert.addr_b) == (addr_a, addr_b) }));
        Ok(())
    }

    // Kills timestamp-only ordering and stream-order resolution of equal source times: a ground
    // report and a position report at one source time resolve to GROUND_UNKNOWN whichever came
    // first, while a ground report with a source time after the position's still wins.
    // REQ: OA-REG-022
    #[test]
    fn same_source_time_ground_and_position_resolve_to_ground_unknown() -> Result<(), String> {
        let mut s = new_surveillance();
        let [pos_then_ground, ground_then_pos, newer_source, exact_tie] =
            [0x123456, 0x123457, 0x123458, 0x123459];
        seed_confirmed_tracks(
            &mut s,
            &[pos_then_ground, ground_then_pos, newer_source, exact_tie],
        )?;

        let tied = 3 * SECOND_NS;
        surveillance_begin(&mut s, tied)?;
        surveillance_event(&mut s, &position(tied, tied, pos_then_ground, 10))?;
        surveillance_event(&mut s, &ground(tied, tied, pos_then_ground, 11))?;
        surveillance_event(&mut s, &ground(tied, tied, ground_then_pos, 12))?;
        surveillance_event(&mut s, &position(tied, tied, ground_then_pos, 13))?;
        surveillance_event(&mut s, &ground(tied, tied, newer_source, 14))?;
        surveillance_event(&mut s, &position(tied, tied, exact_tie, 16))?;
        surveillance_event(&mut s, &ground(tied, tied, exact_tie, 16))?;
        let frame = surveillance_finish(&mut s, None)?;

        // Derivation: ground rows 11, 12, 14 and 16 each change the state (11 and 16 by the tie
        // rule, 12 and 14 by being newer than the seed positions); none is stale. Position rows
        // never count as transitions.
        assert_eq!(frame.ground_transitions_applied, 4);
        assert_eq!(frame.ground_transitions_stale, 0);
        for (address, order, evidence) in [
            (pos_then_ground, 11, GroundEvidence::Unknown),
            (ground_then_pos, 13, GroundEvidence::Unknown),
            (newer_source, 14, GroundEvidence::OnGround),
            (exact_tie, 16, GroundEvidence::Unknown),
        ] {
            assert!(s.ground_transitions.get(&address).is_some_and(|state| {
                state.state == evidence && state.latest.sequence == order
            }));
            let expected = if evidence == GroundEvidence::OnGround {
                (oa_ca::ON_GROUND, oa_msaw::ON_GROUND)
            } else {
                (oa_ca::GROUND_UNKNOWN, oa_msaw::GROUND_UNKNOWN)
            };
            assert_eq!(
                (
                    ground_state_for_track(&s.ground_transitions, address, tied),
                    ground_state_for_msaw(&s.ground_transitions, address, tied),
                ),
                expected
            );
        }

        let coast = 4 * SECOND_NS;
        surveillance_begin(&mut s, coast)?;
        surveillance_finish(&mut s, None)?;
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, pos_then_ground, coast),
            oa_ca::GROUND_UNKNOWN
        );
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, newer_source, coast),
            oa_ca::ON_GROUND
        );
        let later_source_time = 5 * SECOND_NS;
        surveillance_begin(&mut s, later_source_time)?;
        surveillance_event(
            &mut s,
            &position(later_source_time, later_source_time, newer_source, 17),
        )?;
        surveillance_finish(&mut s, None)?;
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, newer_source, later_source_time),
            oa_ca::GROUND_UNKNOWN
        );
        assert_eq!(
            ground_state_for_msaw(&s.ground_transitions, newer_source, later_source_time),
            oa_msaw::GROUND_UNKNOWN
        );
        Ok(())
    }

    // Mutations killed: importer mirror capacity suppressing new POS after unmatched Ground, and
    // importer phase advancement surviving a 257-row cutoff that the runtime refuses atomically.
    // Independent expected phase state is derived from the raw scenario, then checked against the
    // real surveillance consumer after archive adaptation, wire round-trip, and receipt grouping.
    // REQ: OA-RPL-037
    #[test]
    fn generated_ground_phase_matches_consumer_oracle_across_raw_import_cutoffs(
    ) -> Result<(), String> {
        use std::collections::BTreeSet;

        for seed in 0..3u8 {
            let scenario = crate::recordings::test_support::raw_ground_scenario(seed)?;
            let decoded_bytes = scenario.frames.iter().try_fold(0u64, |sum, frame| {
                let bytes =
                    u64::try_from(frame.payload.len()).map_err(|_| "fixture bytes overflow")?;
                sum.checked_add(bytes).ok_or("fixture byte sum overflow")
            })?;
            let imported = crate::recordings::adapt_recorded_frames(
                &scenario.frames,
                crate::recordings_reader::RecordingCounts {
                    total_frames: u64::try_from(scenario.frames.len())
                        .map_err(|_| "frame count overflow")?,
                    total_decoded_bytes: decoded_bytes,
                    ..crate::recordings_reader::RecordingCounts::default()
                },
                crate::recordings::DEVELOPMENT_RECORDING_BUDGET.max_rows,
                *b"ZAU1",
            )
            .map_err(|error| format!("archive importer refused fixture: {error:?}"))?;
            assert_eq!(
                imported
                    .events
                    .iter()
                    .filter(|event| event.kind == EventKind::Ground)
                    .count(),
                33
            );
            assert_eq!(
                imported
                    .events
                    .iter()
                    .filter(|event| event.receipt_ns == scenario.blocked_receipt)
                    .count(),
                crate::session::MAX_EVENTS_PER_RECEIPT + 1
            );
            assert!(imported.events.iter().any(|event| {
                event.receipt_ns == scenario.clear_receipt
                    && event.identity.aircraft_address == scenario.pair[0]
                    && event.kind == EventKind::GroundUnknown
            }));

            let wire = crate::recordings::serialize_recorded_events(&imported.events)
                .map_err(|error| format!("archive output refused: {error:?}"))?;
            let mut cursor = crate::session::session_cursor_new();
            let mut batches = Vec::new();
            for line in wire.split_terminator('\n').skip(1) {
                let event = crate::input::parse_event_line(line)
                    .map_err(|error| format!("normalized row refused: {error:?}"))?;
                if let Some(batch) = crate::session::push_event(&mut cursor, event)
                    .map_err(|error| format!("normalized prefix refused: {error:?}"))?
                {
                    batches.push(batch);
                }
            }
            if let Some(batch) = crate::session::flush_receipt_group(&mut cursor)
                .map_err(|error| format!("normalized final group refused: {error:?}"))?
            {
                batches.push(batch);
            }

            let mut consumer = new_surveillance();
            let mut expected_ground = BTreeSet::new();
            for (cutoff_index, cutoff) in scenario.cutoffs.into_iter().enumerate() {
                if cutoff == scenario.ground_receipt {
                    expected_ground.insert(scenario.pair[0]);
                } else if cutoff == scenario.clear_receipt {
                    expected_ground.remove(&scenario.pair[0]);
                }
                let batch = batches.iter().find(|batch| batch.receipt_ns == cutoff);
                if cutoff == scenario.blocked_receipt {
                    let transported =
                        batch.ok_or("over-budget raw cutoff was dropped by importer")?;
                    assert_eq!(
                        transported.events.len(),
                        crate::session::MAX_EVENTS_PER_RECEIPT + 1
                    );
                    // This low-level surveillance oracle only receives admitted runtime cutoffs;
                    // the full regional consumer separately proves atomic refusal of this batch.
                } else {
                    let batch = batch.ok_or("admitted raw cutoff is missing")?;
                    surveillance_begin(&mut consumer, cutoff)?;
                    for event in &batch.events {
                        surveillance_event(&mut consumer, event)?;
                    }
                    let frame = surveillance_finish(&mut consumer, None)?;
                    if cutoff_index == 0 {
                        assert_eq!(frame.ground_transitions_unmatched, 32);
                        assert!(frame.tracks.is_empty());
                    }
                    if cutoff_index == 3 {
                        assert!(frame.ca_open.iter().any(|alert| {
                            (alert.addr_a, alert.addr_b) == (scenario.pair[0], scenario.pair[1])
                        }));
                    }
                    if cutoff == scenario.ground_receipt {
                        assert!(frame.ca_open.iter().all(|alert| {
                            (alert.addr_a, alert.addr_b) != (scenario.pair[0], scenario.pair[1])
                        }));
                    }
                    if cutoff == scenario.clear_receipt {
                        assert!(frame.ca_open.iter().any(|alert| {
                            (alert.addr_a, alert.addr_b) == (scenario.pair[0], scenario.pair[1])
                        }));
                    }
                }
                for address in scenario.addresses.iter().copied() {
                    let expected = if expected_ground.contains(&address) {
                        oa_ca::ON_GROUND
                    } else {
                        oa_ca::GROUND_UNKNOWN
                    };
                    assert_eq!(
                        ground_state_for_track(&consumer.ground_transitions, address, cutoff),
                        expected,
                        "seed {seed} cutoff {cutoff} address {address:06X}"
                    );
                }
            }
        }
        Ok(())
    }

    // Kills stale/unmatched GROUND clearing an explicit TRACK-down state or refreshing liveness.
    // REQ: OA-REG-002
    #[test]
    fn stale_and_unmatched_ground_do_not_restore_lost_track_feed() -> Result<(), String> {
        let mut s = new_surveillance();
        let address = 0x123456;
        seed_confirmed_tracks(&mut s, &[address])?;
        let latest = 2 * SECOND_NS;

        let lost_at = 3 * SECOND_NS;
        surveillance_begin(&mut s, lost_at)?;
        surveillance_event(&mut s, &track_feed_state(lost_at, false, 3))?;
        surveillance_event(&mut s, &ground(lost_at, latest - 1, address, 4))?;
        let stale = surveillance_finish(&mut s, None)?;
        assert_eq!(stale.ground_transitions_stale, 1);
        assert!(s.track_down);
        assert!(s.down[0]);
        assert_eq!(s.seen[0], Some(lost_at));
        assert_eq!(s.track_measurement_seen_ns, Some(latest));
        assert!(matches!(
            feed_statuses_with_track_period(&s, lost_at, 1_000_000_000)?[0].state,
            FeedState::Lost { .. }
        ));

        let unmatched_at = 4 * SECOND_NS;
        surveillance_begin(&mut s, unmatched_at)?;
        surveillance_event(&mut s, &ground(unmatched_at, unmatched_at, address + 1, 5))?;
        let unmatched = surveillance_finish(&mut s, None)?;
        assert_eq!(unmatched.ground_transitions_unmatched, 1);
        assert!(s.track_down);
        assert!(s.down[0]);
        assert_eq!(s.seen[0], Some(lost_at));
        assert_eq!(s.track_measurement_seen_ns, Some(latest));
        assert!(matches!(
            feed_statuses_with_track_period(&s, unmatched_at, 1_000_000_000)?[0].state,
            FeedState::Lost { .. }
        ));
        Ok(())
    }

    // Kills a non-reclaiming ground table: expired identities free capacity for refill.
    // REQ: OA-REG-002
    #[test]
    fn ground_evidence_is_reclaimed_on_track_retirement_and_refills_within_bound(
    ) -> Result<(), String> {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.max_tracks = 2;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        s.ground_transitions
            .insert(0x100001, GroundCausality::default());
        s.ground_transitions
            .insert(0x100002, GroundCausality::default());
        assert_eq!(s.ground_transitions.len(), profile.max_tracks);
        surveillance_begin(&mut s, SECOND_NS)?;
        let mut unmatched = position(SECOND_NS, SECOND_NS, 0x100099, 1);
        unmatched.identity.flight_gufi = 0;
        unmatched.kind = EventKind::GroundUnknown;
        surveillance_stage_event(&s, &unmatched).map_err(|error| error.message().to_owned())?;
        surveillance_event(&mut s, &unmatched)?;
        assert_eq!(s.ground_transitions.len(), profile.max_tracks);
        assert!(!s.ground_transitions.contains_key(&0x100099));
        prune_ground_transitions(&mut s.ground_transitions, &BTreeMap::new());
        assert!(s.ground_transitions.is_empty());
        s.ground_transitions
            .insert(0x100003, GroundCausality::default());
        s.ground_transitions
            .insert(0x100004, GroundCausality::default());
        assert_eq!(s.ground_transitions.len(), profile.max_tracks);
        Ok(())
    }

    fn position_with_callsign(
        receipt_ns: i64,
        address: u32,
        sequence: u64,
        callsign: Option<[u8; 8]>,
    ) -> NormalizedEvent {
        let mut event = position(receipt_ns, receipt_ns, address, sequence);
        if let EventKind::Position { track_callsign, .. } = &mut event.kind {
            *track_callsign = callsign;
        }
        event
    }

    fn finish_with_call_sign_evidence(
        s: &mut Surveillance,
    ) -> Result<Vec<Option<TrackCallsignEvidence>>, String> {
        let mut evidence = Vec::with_capacity(s.profile.max_tracks);
        let mut selector = |track: &ObservedTrack, source: Option<TrackCallsignEvidence>| {
            evidence.push(source);
            Ok(oa_display::core::traffic::TrafficBlockPolicy {
                address: track.address,
                detail: oa_display::core::traffic::TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        surveillance_finish_with_traffic_policy_and_track_period(
            s,
            None,
            true,
            None,
            &mut selector,
            SECOND_NS,
        )?;
        Ok(evidence)
    }

    fn run_sparse_aircraft_profile(
        profile: SurveillanceProfile,
    ) -> Result<SurveillanceFrame, String> {
        let base_ns = 1_893_456_780_000_000_000i64;
        let mut surveillance =
            surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        let mut latest = None;
        // Three reports 25 s apart: past the live profile's 20 s confirmation window, inside the
        // archived profile's 90 s (3 x 30 s). Eighty-five ticks leave the last report 35 s old,
        // past the archived coast age (3 x 10 s) and inside its 120 s drop age.
        for tick in 0..=85i64 {
            let cutoff = base_ns + tick * SECOND_NS;
            surveillance_begin(&mut surveillance, cutoff)?;
            if [0, 25, 50].contains(&tick) {
                let sequence =
                    u64::try_from(tick).map_err(|_| "fixture tick exceeds sequence width")?;
                let mut event = position(cutoff, cutoff, SPARSE_TEST_ADDRESS, sequence);
                if let EventKind::Position {
                    east_mmps,
                    north_mmps,
                    ..
                } = &mut event.kind
                {
                    *east_mmps = 0;
                    *north_mmps = 0;
                }
                surveillance_event(&mut surveillance, &event)?;
            }
            latest = Some(surveillance_finish(&mut surveillance, None)?);
        }
        latest.ok_or_else(|| "sparse profile produced no surveillance frame".to_owned())
    }

    // REQ: OA-REG-013
    #[test]
    fn archived_timing_confirms_and_coasts_sparse_reports() -> Result<(), String> {
        let live_style = run_sparse_aircraft_profile(DEFAULT_SURVEILLANCE_PROFILE)?;
        let mut archived_profile = DEFAULT_SURVEILLANCE_PROFILE;
        archived_profile.tracker_timing = TrackerTimingProfile::ArchivedFixed10_30_120V1;
        let archived = run_sparse_aircraft_profile(archived_profile)?;

        // The live profile also confirms these ICAO reports now (its ICAO window runs to the 60 s
        // drop age), so what archived timing must do is confirm them under its own 90 s window,
        // with no extension.
        assert!(
            archived.tracker_stats.confirmed >= 1
                && archived.tracker_stats.confirmed >= live_style.tracker_stats.confirmed
                && archived.tracker_stats.init_window_extended == 0,
            "archived timing did not confirm the three sparse reports: archive={:?}, default={:?}",
            archived.tracker_stats,
            live_style.tracker_stats
        );
        assert!(archived
            .tracks
            .iter()
            .zip(&archived.flags)
            .any(|(track, flags)| {
                track.address == SPARSE_TEST_ADDRESS && flags & O_COAST == O_COAST
            }));
        Ok(())
    }

    /// `position` carrying the given accuracy.
    fn position_accurate(
        receipt_ns: i64,
        address: u32,
        sequence: u64,
        accuracy: crate::input::PositionAccuracy,
    ) -> NormalizedEvent {
        let mut event = position(receipt_ns, receipt_ns, address, sequence);
        if let EventKind::Position { accuracy: slot, .. } = &mut event.kind {
            *slot = accuracy;
        }
        event
    }

    /// Two reports one second apart for each (address, accuracy) pair; returns the last frame.
    fn run_pair(
        s: &mut Surveillance,
        rows: &[(u32, crate::input::PositionAccuracy)],
        first_second: i64,
    ) -> Result<SurveillanceFrame, String> {
        let mut latest = None;
        for step in 0..2i64 {
            let time = (first_second + step) * SECOND_NS;
            surveillance_begin(s, time)?;
            for (index, (address, accuracy)) in rows.iter().copied().enumerate() {
                let sequence = u64::try_from(first_second + step)
                    .map_err(|_| "negative fixture second")?
                    * 100
                    + u64::try_from(index).map_err(|_| "fixture index")?;
                surveillance_event(s, &position_accurate(time, address, sequence, accuracy))?;
            }
            latest = Some(surveillance_finish(s, None)?);
        }
        latest.ok_or_else(|| "no frame".to_owned())
    }

    fn accuracy_of_epu(epu_m: f64, low_quality: bool) -> crate::input::PositionAccuracy {
        crate::input::PositionAccuracy {
            pos_sigma_mm: (epu_m / 2.4477 * 1000.0).round() as u32,
            vel_sigma_mmps: 10_000,
            vel_lag_ms: 0,
            has_velocity: true,
            low_quality,
        }
    }

    fn track_r95_and_flags(frame: &SurveillanceFrame, address: u32) -> (f32, u16) {
        let index = frame
            .tracks
            .iter()
            .position(|track| track.address == address)
            .expect("the track is confirmed and published");
        (frame.tracks[index].r95_mm as f32, frame.flags[index])
    }

    // Kills a tracker that drops a below-bar row or omits its flag: every below-bar row gives a
    // confirmed track with O_LOW_QUALITY and O_UNCERTAIN, sized by the row's own accuracy, and a
    // passing row clears the flag again.
    // REQ: OA-REG-021
    #[test]
    fn below_bar_rows_confirm_flagged_with_their_own_noise_and_recover_on_a_passing_row(
    ) -> Result<(), String> {
        // Derivation: NACp 7 is EPU 185.2 m and unknown is 926 m, each divided by 2.4477 to a
        // one-axis sigma; NACp 9 (30 m) is the passing row. A track is no better than its input
        // and a coarser input gives a larger track radius.
        let nacp7 = accuracy_of_epu(185.2, true);
        let unknown = crate::input::PositionAccuracy::UNKNOWN;
        let passing = accuracy_of_epu(30.0, false);
        let mut s = new_surveillance();
        let frame = run_pair(
            &mut s,
            &[(0x111111, nacp7), (0x222222, unknown), (0x333333, passing)],
            1,
        )?;
        let (r95_nacp7, flags_nacp7) = track_r95_and_flags(&frame, 0x111111);
        let (r95_unknown, flags_unknown) = track_r95_and_flags(&frame, 0x222222);
        let (r95_passing, flags_passing) = track_r95_and_flags(&frame, 0x333333);
        for flags in [flags_nacp7, flags_unknown] {
            assert_eq!(flags & O_LOW_QUALITY, O_LOW_QUALITY);
            assert_eq!(flags & O_UNCERTAIN, O_UNCERTAIN);
        }
        assert_eq!(flags_passing & O_LOW_QUALITY, 0);
        assert!(r95_unknown <= 926_000.0 && r95_unknown > r95_nacp7);
        assert!(r95_nacp7 <= 185_200.0 && r95_nacp7 > r95_passing);
        assert_eq!(frame.low_quality_tracks, 2);

        // A passing row after a below-bar one clears the flag on the next frame.
        let mut s = new_surveillance();
        run_pair(&mut s, &[(0x111111, nacp7)], 1)?;
        surveillance_begin(&mut s, 3 * SECOND_NS)?;
        surveillance_event(
            &mut s,
            &position_accurate(3 * SECOND_NS, 0x111111, 300, passing),
        )?;
        let recovered = surveillance_finish(&mut s, None)?;
        let (_, flags) = track_r95_and_flags(&recovered, 0x111111);
        assert_eq!(flags & O_LOW_QUALITY, 0);
        assert_eq!(recovered.low_quality_tracks, 0);
        Ok(())
    }

    // Kills a tracker that sizes every row at the old fixed 10 m: a NACp 10 track (EPU 10 m,
    // sigma 4.09 m) ends smaller than a track fed the same reports at sigma 10 m.
    // REQ: OA-REG-021
    #[test]
    fn nacp_10_covariance_comes_from_nacp_not_the_fixed_ten_metres() -> Result<(), String> {
        let nacp10 = accuracy_of_epu(10.0, false);
        let mut s = new_surveillance();
        let frame = run_pair(
            &mut s,
            &[
                (0x111111, nacp10),
                (0x222222, crate::input::PositionAccuracy::FIXED_10M),
            ],
            1,
        )?;
        let (r95_nacp10, _) = track_r95_and_flags(&frame, 0x111111);
        let (r95_fixed, _) = track_r95_and_flags(&frame, 0x222222);
        // Derivation: sigma 4.086 m against 10 m is a ratio of 0.41; the filter posterior keeps
        // most of that ratio, so require it to be under 0.7.
        assert!(r95_nacp10 < 0.7 * r95_fixed, "{r95_nacp10} vs {r95_fixed}");
        Ok(())
    }

    // Kills an anonymous (bit 24) address sharing a track or a flight with the ICAO address of the
    // same low 24 bits, and an anonymous track without the unconfirmed-identity flag.
    // REQ: OA-REG-024
    #[test]
    fn anonymous_address_is_its_own_unconfirmed_track() -> Result<(), String> {
        let icao = 0x00AB_CDEF;
        let anonymous = 0x0100_0000 | icao;
        let mut s = new_surveillance();
        let accuracy = crate::input::PositionAccuracy::FIXED_10M;
        let frame = run_pair(&mut s, &[(icao, accuracy), (anonymous, accuracy)], 1)?;
        assert_eq!(frame.tracks.len(), 2);
        let (_, icao_flags) = track_r95_and_flags(&frame, icao);
        let (_, anonymous_flags) = track_r95_and_flags(&frame, anonymous);
        assert_eq!(
            anonymous_flags & O_IDENTITY_UNCONFIRMED,
            O_IDENTITY_UNCONFIRMED
        );
        assert_eq!(icao_flags & O_IDENTITY_UNCONFIRMED, 0);
        Ok(())
    }

    // Kills a confirmation window that is not 20 s on the live profile: reports 8 s apart confirm,
    // reports 25 s apart of a non-ICAO address do not and are counted tentative, while an ICAO
    // address (which runs to the 60 s drop age) confirms them.
    // REQ: OA-REG-021
    #[test]
    fn live_profile_confirms_reports_eight_seconds_apart_not_twenty_five() -> Result<(), String> {
        let accuracy = crate::input::PositionAccuracy::FIXED_10M;
        let mut s = new_surveillance();
        let mut latest = None;
        // Two reports 8 s apart, all inside the 20 s window.
        for second in [1i64, 9] {
            surveillance_begin(&mut s, second * SECOND_NS)?;
            let sequence = u64::try_from(second).map_err(|_| "second")?;
            surveillance_event(
                &mut s,
                &position_accurate(second * SECOND_NS, 0x111111, sequence, accuracy),
            )?;
            latest = Some(surveillance_finish(&mut s, None)?);
        }
        let confirmed = latest.ok_or("no frame")?;
        assert_eq!(confirmed.tracks.len(), 1);
        assert_eq!(confirmed.tentative_tracks, 0);

        let mut s = new_surveillance();
        let mut latest = None;
        // 25 s apart, the address with the non-ICAO bit set: the second report is past the
        // window, so no track is confirmed.
        for second in [1i64, 26] {
            surveillance_begin(&mut s, second * SECOND_NS)?;
            let sequence = u64::try_from(second).map_err(|_| "second")?;
            let non_icao = 0x111111 | (1 << 24);
            surveillance_event(
                &mut s,
                &position_accurate(second * SECOND_NS, non_icao, sequence, accuracy),
            )?;
            latest = Some(surveillance_finish(&mut s, None)?);
        }
        let tentative = latest.ok_or("no frame")?;
        assert!(tentative.tracks.is_empty());
        assert_eq!(tentative.tentative_tracks, 1);

        // The same two reports of an ICAO address: confirmed (the extended window).
        let mut s = new_surveillance();
        let mut latest = None;
        for second in [1i64, 26] {
            surveillance_begin(&mut s, second * SECOND_NS)?;
            let sequence = u64::try_from(second).map_err(|_| "second")?;
            surveillance_event(
                &mut s,
                &position_accurate(second * SECOND_NS, 0x111111, sequence, accuracy),
            )?;
            latest = Some(surveillance_finish(&mut s, None)?);
        }
        let extended = latest.ok_or("no frame")?;
        assert_eq!(extended.tracks.len(), 1);
        assert_eq!(extended.tentative_tracks, 0);
        Ok(())
    }

    // Kills a window change leaking to other profiles: every profile except the live one keeps
    // init_n x init_interval.
    // REQ: OA-REG-021
    #[test]
    fn only_the_live_profile_has_its_own_confirmation_window() {
        let live = tracker_config_for_profile(DEFAULT_SURVEILLANCE_PROFILE);
        assert_eq!(
            live.init_confirm_window_ns,
            oa_track::params::ADSB_CONFIRM_WINDOW_NS
        );
        assert_eq!(live.init_confirm_window_ns, 20 * SECOND_NS);
        let mut archived_profile = DEFAULT_SURVEILLANCE_PROFILE;
        archived_profile.tracker_timing = TrackerTimingProfile::ArchivedFixed10_30_120V1;
        let archived = tracker_config_for_profile(archived_profile);
        // Derivation: init_n 2 x the 30 s archived init interval = 60 s, per the old computation.
        assert_eq!(
            archived.init_confirm_window_ns,
            i64::from(archived.init_n) * archived.init_interval_ns
        );
        assert_eq!(
            archived.init_confirm_window_ns,
            i64::from(archived.init_n) * RECORDED_HOUR_INIT_INTERVAL_NS
        );
    }

    // Kills a ground state that never expires or that hides the aircraft from CA and MSAW:
    // ON_GROUND lapses to GROUND_UNKNOWN after 15 s and an airborne position clears it at once.
    // REQ: OA-REG-022
    #[test]
    fn ground_state_expires_after_fifteen_seconds_and_an_airborne_position_clears_it(
    ) -> Result<(), String> {
        let address = 0x123456;
        let mut s = new_surveillance();
        seed_confirmed_tracks(&mut s, &[address, 0x123457])?;
        let at = 3 * SECOND_NS;
        surveillance_begin(&mut s, at)?;
        surveillance_event(&mut s, &ground(at, at, address, 10))?;
        let grounded = surveillance_finish(&mut s, None)?;
        assert!(grounded.ca_stats.ground_excluded > 0);
        let state = |now_ns| ground_state_for_track(&s.ground_transitions, address, now_ns);
        // Derivation: ground at 3 s holds while age < 15 s, so 17.999 s still holds and 18 s lapses.
        assert_eq!(state(at + GROUND_EXPIRY_NS - 1), oa_ca::ON_GROUND);
        assert_eq!(state(at + GROUND_EXPIRY_NS), oa_ca::GROUND_UNKNOWN);
        assert_eq!(
            ground_state_for_msaw(&s.ground_transitions, address, at + GROUND_EXPIRY_NS),
            oa_msaw::GROUND_UNKNOWN
        );
        // The expired aircraft is evaluated by CA: it is not excluded as ground any more.
        let later = at + GROUND_EXPIRY_NS;
        surveillance_begin(&mut s, later)?;
        let expired = surveillance_finish(&mut s, None)?;
        assert_eq!(expired.ca_stats.ground_excluded, 0);
        assert_eq!(expired.ca_stats.tracks, 2);

        // An airborne position clears ON_GROUND without waiting for the expiry.
        let mut s = new_surveillance();
        seed_confirmed_tracks(&mut s, &[address, 0x123457])?;
        surveillance_begin(&mut s, at)?;
        surveillance_event(&mut s, &ground(at, at, address, 10))?;
        surveillance_finish(&mut s, None)?;
        let next = 4 * SECOND_NS;
        surveillance_begin(&mut s, next)?;
        surveillance_event(&mut s, &position(next, next, address, 11))?;
        surveillance_finish(&mut s, None)?;
        assert_eq!(
            ground_state_for_track(&s.ground_transitions, address, next),
            oa_ca::GROUND_UNKNOWN
        );
        Ok(())
    }

    // REQ: OA-REG-013
    #[test]
    fn archived_tracker_profile_uses_its_declared_drop_interval() -> Result<(), String> {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.tracker_timing = TrackerTimingProfile::ArchivedFixed10_30_120V1;
        let s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        assert_eq!(tracker_drop_after_ns(&s), RECORDED_HOUR_DROP_AFTER_NS);
        Ok(())
    }

    // Kills mutation: a report at the render cutoff defers the exact tracker tick, so the shell
    // exports only that report's row and omits other confirmed live tracks.
    // REQ: OA-REG-013
    #[test]
    fn archived_tick_cutoff_keeps_all_live_tracks_with_jittered_sources() -> Result<(), String> {
        let addresses = [0x123451, 0x123452, 0x123453];
        let base_ns = 1_893_456_780_000_000_000i64;
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.max_tracks = addresses.len();
        profile.tracker_timing = TrackerTimingProfile::ArchivedFixed10_30_120V1;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;

        for tick in 0..=40i64 {
            let receipt_ns = base_ns + (tick + 1) * SECOND_NS;
            surveillance_begin(&mut s, receipt_ns)?;
            for (index, address) in addresses.iter().copied().enumerate() {
                let jitter_ns = i64::try_from(addresses.len() - index - 1)
                    .map_err(|_| "jitter index width")?
                    * 100_000_000;
                let sequence = u64::try_from(tick)
                    .map_err(|_| "tick sequence width")?
                    .checked_mul(u64::try_from(addresses.len()).map_err(|_| "address count width")?)
                    .and_then(|value| value.checked_add(u64::try_from(index).ok()?))
                    .ok_or("position sequence overflow")?;
                let event = position(receipt_ns, receipt_ns - jitter_ns, address, sequence);
                surveillance_event(&mut s, &event)?;
            }
            let frame = surveillance_finish(&mut s, None)?;
            if tick >= 32 {
                assert_eq!(frame.tracks.len(), addresses.len());
                for address in addresses {
                    assert!(frame.tracks.iter().any(|track| track.address == address));
                }
                assert!(frame.tracks.iter().all(|track| {
                    frame
                        .time_ns
                        .checked_sub(track.newest_source_ns)
                        .is_some_and(|age| (0..RECORDED_HOUR_DROP_AFTER_NS).contains(&age))
                }));
            }
        }
        Ok(())
    }

    // Kills per-frame callsign-proof clearing and verifies coast retention plus proof clearing
    // after a changed or missing accepted callsign.
    // REQ: OA-REG-002
    #[test]
    fn callsign_proof_survives_coast_and_missing_report_clears_it() -> Result<(), String> {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.max_tracks = 1;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        let address = 0x123456;
        let callsign = *b"N123AB\0\0";
        for receipt in [SECOND_NS, 2 * SECOND_NS] {
            surveillance_begin(&mut s, receipt)?;
            surveillance_event(
                &mut s,
                &position_with_callsign(
                    receipt,
                    address,
                    u64::try_from(receipt).unwrap(),
                    Some(callsign),
                ),
            )?;
            finish_with_call_sign_evidence(&mut s)?;
        }
        assert!(s.track_callsigns.contains_key(&address));

        let coast_receipt = 3 * SECOND_NS;
        surveillance_begin(&mut s, coast_receipt)?;
        let coast_evidence = finish_with_call_sign_evidence(&mut s)?;
        assert!(coast_evidence.iter().flatten().any(|evidence| {
            evidence.callsign == callsign && evidence.source_ns == 2 * SECOND_NS
        }));

        let missing_receipt = 4 * SECOND_NS;
        surveillance_begin(&mut s, missing_receipt)?;
        surveillance_event(
            &mut s,
            &position_with_callsign(missing_receipt, address, 4, Some(*b"N999ZZ\0\0")),
        )?;
        let changed_evidence = finish_with_call_sign_evidence(&mut s)?;
        assert!(changed_evidence.iter().all(Option::is_none));
        assert!(!s.track_callsigns.contains_key(&address));

        let reobserved_receipt = 5 * SECOND_NS;
        surveillance_begin(&mut s, reobserved_receipt)?;
        surveillance_event(
            &mut s,
            &position_with_callsign(reobserved_receipt, address, 5, Some(*b"N999ZZ\0\0")),
        )?;
        let reobserved = finish_with_call_sign_evidence(&mut s)?;
        assert!(reobserved.iter().flatten().any(|evidence| {
            evidence.callsign == *b"N999ZZ\0\0" && evidence.source_ns == reobserved_receipt
        }));

        let missing_receipt = 6 * SECOND_NS;
        surveillance_begin(&mut s, missing_receipt)?;
        surveillance_event(
            &mut s,
            &position_with_callsign(missing_receipt, address, 6, None),
        )?;
        let missing_evidence = finish_with_call_sign_evidence(&mut s)?;
        assert!(missing_evidence.iter().all(Option::is_none));
        assert!(!s.track_callsigns.contains_key(&address));
        Ok(())
    }

    // A report is judged against its own track's newest update, not the newest of every track:
    // reports of other aircraft arrive with later source times, and the callsign of a report that
    // is its track's newest is still taken (and one without a callsign still removes it), so a
    // block shows what its address last reported.
    // REQ: OA-REG-085
    #[test]
    fn a_callsign_is_taken_from_the_tracks_newest_report_when_other_tracks_are_ahead(
    ) -> Result<(), String> {
        let mut s = surveillance_new_with_profile(
            test_model(),
            test_config(100.0),
            DEFAULT_SURVEILLANCE_PROFILE,
        )?;
        let (a, b) = (0x123456, 0x654321);
        let mut seq = 0;
        let mut send =
            |s: &mut Surveillance, source_s: i64, address, callsign| -> Result<(), String> {
                seq += 1;
                let receipt = (20 + seq) * SECOND_NS;
                surveillance_begin(s, receipt)?;
                let mut event = position(receipt, source_s * SECOND_NS, address, seq as u64);
                if let EventKind::Position { track_callsign, .. } = &mut event.kind {
                    *track_callsign = callsign;
                }
                surveillance_event(s, &event)?;
                finish_with_call_sign_evidence(s).map(|_| ())
            };
        send(&mut s, 11, a, Some(*b"UAL111\0\0"))?;
        send(&mut s, 12, a, Some(*b"UAL111\0\0"))?;
        // Another aircraft's newer report puts the newest of all tracks at 20 s.
        send(&mut s, 20, b, None)?;
        // This aircraft's next reports are the newest of its own track and older than 20 s.
        send(&mut s, 13, a, Some(*b"UAL222\0\0"))?;
        assert_eq!(
            s.track_callsigns.get(&a).map(|held| held.callsign),
            None,
            "a changed callsign is a conflict and removes the evidence"
        );
        send(&mut s, 14, a, Some(*b"UAL222\0\0"))?;
        let held = s.track_callsigns.get(&a).copied();
        assert_eq!(held.map(|held| held.callsign), Some(*b"UAL222\0\0"));
        assert_eq!(held.map(|held| held.source_ns), Some(14 * SECOND_NS));
        send(&mut s, 15, a, None)?;
        assert!(!s.track_callsigns.contains_key(&a));
        Ok(())
    }

    // Kills a non-reclaiming fixed callsign table: a one-track profile expires the old entry,
    // frees its address, and admits fresh evidence for a replacement track.
    // REQ: OA-REG-002
    #[test]
    fn callsign_proof_expires_and_refills_at_selected_track_capacity() -> Result<(), String> {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.max_tracks = 1;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        let first_address = 0x123456;
        let replacement_address = 0x123457;
        let callsign = *b"N123AB\0\0";
        for receipt in [SECOND_NS, 2 * SECOND_NS] {
            surveillance_begin(&mut s, receipt)?;
            surveillance_event(
                &mut s,
                &position_with_callsign(
                    receipt,
                    first_address,
                    u64::try_from(receipt).unwrap(),
                    Some(callsign),
                ),
            )?;
            finish_with_call_sign_evidence(&mut s)?;
        }
        assert_eq!(s.track_callsigns.len(), profile.max_tracks);

        let last_source = 2 * SECOND_NS;
        let at_expiry = last_source + s.tracker_drop_after_ns;
        for receipt in [at_expiry, at_expiry + SECOND_NS] {
            surveillance_begin(&mut s, receipt)?;
            finish_with_call_sign_evidence(&mut s)?;
        }
        assert!(!s.track_callsigns.contains_key(&first_address));
        assert!(s.track_callsigns.is_empty());

        for receipt in [
            at_expiry + 2 * SECOND_NS,
            at_expiry + 3 * SECOND_NS,
            at_expiry + 4 * SECOND_NS,
        ] {
            surveillance_begin(&mut s, receipt)?;
            surveillance_event(
                &mut s,
                &position_with_callsign(
                    receipt,
                    replacement_address,
                    u64::try_from(receipt).unwrap(),
                    Some(callsign),
                ),
            )?;
            finish_with_call_sign_evidence(&mut s)?;
        }
        assert_eq!(s.track_callsigns.len(), profile.max_tracks);
        assert!(s.track_callsigns.contains_key(&replacement_address));
        Ok(())
    }

    fn position_at_altitude(altitude: i32) -> NormalizedEvent {
        let mut event = position(SECOND_NS, SECOND_NS, 0x00ab_cdef, 1);
        if let EventKind::Position {
            altitude_ft,
            vertical_rate_fpm,
            ..
        } = &mut event.kind
        {
            *altitude_ft = Some(altitude);
            *vertical_rate_fpm = Some(500);
        }
        event
    }

    // REQ: OA-REG-027
    #[test]
    fn an_altitude_outside_the_bounds_keeps_the_position_and_is_counted() {
        // The bounds are -2,000 and 100,000 ft inclusive: each end is used, 1 ft outside is not.
        // The out-of-range cases count 1 and leave the position tracked without an altitude;
        // the in-range cases count 0 and keep their altitude as barometric evidence.
        for (altitude, kept) in [
            (-2_001, false),
            (-2_000, true),
            (100_000, true),
            (100_001, false),
            (i32::MIN, false),
            (i32::MAX, false),
        ] {
            let mut s = new_surveillance();
            surveillance_begin(&mut s, SECOND_NS).expect("begin frame");
            let event = position_at_altitude(altitude);
            assert_eq!(surveillance_stage_event(&s, &event), Ok(()), "{altitude}");
            surveillance_event(&mut s, &event).expect("position event");
            assert_eq!(s.altitude_out_of_range, u64::from(!kept), "{altitude}");
            assert_eq!(s.baro_seen.contains_key(&0x00ab_cdef), kept, "{altitude}");
            if kept {
                assert_eq!(s.baro_seen[&0x00ab_cdef].alt_ft(), altitude);
            }
            // The position itself was tracked and counted as seen, kept or not.
            assert_eq!(s.seen[0], Some(SECOND_NS), "{altitude}");
            assert_eq!(tracker_stats(&s.tracker).started, 1, "{altitude}");
            assert_eq!(s.track_measurement_seen_ns, Some(SECOND_NS), "{altitude}");
        }
    }

    // REQ: OA-REG-027
    #[test]
    fn a_vertical_rate_outside_the_bounds_keeps_the_position_and_is_counted_on_its_own() {
        // Real-shaped: a 25,000 ft report whose rate field read 128,456 ft/min, as adsb.lol rows
        // from 2026-11-17 do. The position and altitude are tracked, only the rate is dropped.
        for (rate, kept) in [
            (128_456, false),
            (-128_456, false),
            (30_001, false),
            (-30_001, false),
            (30_000, true),
            (-30_000, true),
            (0, true),
            (i32::MIN + 1, false),
            (i32::MAX, false),
        ] {
            let mut s = new_surveillance();
            surveillance_begin(&mut s, SECOND_NS).expect("begin frame");
            let mut event = position_at_altitude(25_000);
            if let EventKind::Position {
                vertical_rate_fpm, ..
            } = &mut event.kind
            {
                *vertical_rate_fpm = Some(rate);
            }
            assert_eq!(surveillance_stage_event(&s, &event), Ok(()), "{rate}");
            surveillance_event(&mut s, &event).expect("position event");
            assert_eq!(
                surveillance_vertical_rate_out_of_range(&s),
                u64::from(!kept),
                "{rate}"
            );
            assert_eq!(s.altitude_out_of_range, 0, "{rate}");
            assert_eq!(tracker_stats(&s.tracker).started, 1, "{rate}");
            assert_eq!(tracker_stats(&s.tracker).refused, [0; 7], "{rate}");
            assert!(s.baro_seen.contains_key(&0x00ab_cdef), "{rate}");
        }
    }

    // REQ: OA-CA-065
    #[test]
    fn a_reported_rate_is_kept_in_steps_of_four_and_rounds_to_the_nearest() {
        for (rate, steps) in [
            (0, 0),
            (1, 0),
            (2, 1),
            (3, 1),
            (4, 1),
            (5, 1),
            (6, 2),
            (-1, 0),
            (-2, -1),
            (-3, -1),
            (-5, -1),
            (-6, -2),
            (30_000, 7_500),
            (-30_000, -7_500),
            (i32::MAX, i16::MAX),
            (i32::MIN, i16::MIN + 1),
        ] {
            assert_eq!(rate_to_q4(rate), steps, "{rate}");
        }
        assert_ne!(rate_to_q4(i32::MIN), oa_ca::NO_REPORT_RATE);
    }

    fn reported_rate_q4(s: &Surveillance, address: u32, time_ns: i64) -> i16 {
        reported_rate_outcome(s, address, time_ns).0 .0
    }

    /// Two reports of `address`, 6 s apart, the second at `at_ns` at 5,000 ft with `rate_fpm` and
    /// the first at the altitude that rate gives: a rate the altitudes agree with.
    fn rated(s: &mut Surveillance, address: u32, at_ns: i64, rate_fpm: i32) {
        let before = 5_000 - rate_fpm / 10;
        note_baro_evidence(s, address, at_ns - 6 * SECOND_NS, before, None);
        note_baro_evidence(s, address, at_ns, 5_000, Some(rate_fpm));
    }

    // REQ: OA-CA-065
    #[test]
    fn the_own_rate_reaches_the_alert_for_twenty_five_seconds_inclusive_and_never_a_fast_one() {
        let mut s = new_surveillance();
        let base = 1_893_456_780 * SECOND_NS + 100 * SECOND_NS;
        let none = oa_ca::NO_REPORT_RATE;
        rated(&mut s, 7, base, -4_000);
        let at = |s: &Surveillance, offset_ns: i64| reported_rate_q4(s, 7, base + offset_ns);
        assert_eq!(at(&s, 0), -1_000);
        // The margin grows 500 ft/min for each second of the age of the report, rounded up.
        let growth = |offset_ns: i64| reported_rate_outcome(&s, 7, base + offset_ns).0 .1;
        assert_eq!(growth(0), 0);
        assert_eq!(growth(1), 1);
        assert_eq!(growth(SECOND_NS), 500);
        assert_eq!(growth(SECOND_NS + 1), 501);
        assert_eq!(growth(25 * SECOND_NS), 12_500);
        assert_eq!(at(&s, 25 * SECOND_NS), -1_000);
        assert_eq!(at(&s, 25 * SECOND_NS + 1), none);
        assert_eq!(at(&s, -1), none);
        assert_eq!(reported_rate_q4(&s, 8, base), none);
        // A later altitude without a rate replaces the reported one; the rate of the altitudes
        // takes its place: 100 ft down in 4 s (the reference is the report 6 s before the last)
        // from 5,100 ft reads -1,500 ft/min over 4 s.
        note_baro_evidence(&mut s, 7, base + 4 * SECOND_NS, 5_000 - 100, None);
        assert_eq!(s.baro_seen[&7].alt_ft(), 4_900);
        let altitudes = reported_rate_q4(&s, 7, base + 4 * SECOND_NS);
        assert_eq!(
            i32::from(altitudes) * 4,
            s.baro_seen[&7].own.altitude_rate_fpm().unwrap()
        );
        assert_ne!(altitudes, none);
        // A report with a rate replaces it; an older one changes nothing.
        rated(&mut s, 7, base + 120 * SECOND_NS, 2_000);
        assert_eq!(reported_rate_q4(&s, 7, base + 130 * SECOND_NS), 500);
        note_baro_evidence(&mut s, 7, base + 119 * SECOND_NS, 5_300, Some(-2_000));
        assert_eq!(reported_rate_q4(&s, 7, base + 130 * SECOND_NS), 500);
        // An aircraft with no report of a rate and no reference four seconds back has none to give.
        note_baro_evidence(&mut s, 9, base, 5_000, None);
        note_baro_evidence(&mut s, 9, base + SECOND_NS, 5_000, None);
        assert_eq!(reported_rate_q4(&s, 9, base + SECOND_NS), none);
        // A rate the default bound does not cover with its margin (1.2 times) is not given, in
        // either direction; the last one that is covered is.
        for (rate_index, (rate, given)) in [
            (8_332, true),
            (8_336, false),
            (-8_332, true),
            (-8_336, false),
            (20_000, false),
            (-19_264, false),
        ]
        .into_iter()
        .enumerate()
        {
            let time = base + (200 + 40 * i64::try_from(rate_index).unwrap_or(0)) * SECOND_NS;
            rated(&mut s, 7, time, rate);
            let got = reported_rate_q4(&s, 7, time);
            assert_eq!(got != none, given, "{rate}");
            if given {
                assert_eq!(i32::from(got) * 4, rate, "{rate}");
            }
        }
    }

    // REQ: OA-CA-065
    #[test]
    fn a_reported_rate_the_altitudes_disagree_with_is_not_given_and_is_counted() {
        let base = 1_893_456_780 * SECOND_NS + 100 * SECOND_NS;
        let none = oa_ca::NO_REPORT_RATE;
        // The second report `span_ns` after the first, `delta_ft` higher, reporting `rate_fpm`:
        // whether it is given at the second, and how many disagreements the session counted.
        let check = |span_ns: i64, delta_ft: i32, rate_fpm: i32| {
            let mut s = new_surveillance();
            note_baro_evidence(&mut s, 7, base, 5_000, None);
            note_baro_evidence(&mut s, 7, base + span_ns, 5_000 + delta_ft, Some(rate_fpm));
            (
                reported_rate_q4(&s, 7, base + span_ns) != none,
                rate_disagrees(&s),
            )
        };
        // The evidence is one `OwnRate`, shared with the terrain warning, 16 bytes.
        assert_eq!(std::mem::size_of::<BaroEvidence>(), 16);
        // The floor: 6 s, 100 ft is 1,000 ft/min against a reported level rate, which agrees at
        // the limit and not a foot more.
        assert_eq!(check(6 * SECOND_NS, 100, 0), (true, 0));
        assert_eq!(check(6 * SECOND_NS, 101, 0), (false, 1));
        assert_eq!(check(6 * SECOND_NS, -100, 0), (true, 0));
        assert_eq!(check(6 * SECOND_NS, -101, 0), (false, 1));
        // The fraction: half of 4,000 is 2,000, so 2,000 ft/min of the altitudes agrees with a
        // reported 4,000 and 1,990 does not, and the sign counts.
        assert_eq!(check(6 * SECOND_NS, -200, -4_000), (true, 0));
        assert_eq!(check(6 * SECOND_NS, -199, -4_000), (false, 1));
        assert_eq!(check(6 * SECOND_NS, 200, 4_000), (true, 0));
        assert_eq!(check(6 * SECOND_NS, 199, 4_000), (false, 1));
        assert_eq!(check(6 * SECOND_NS, 200, -4_000), (false, 1));
        // The span: under 4 s and over 10 s give no rate of the altitudes, so nothing is checked
        // and nothing is counted; 4 s and 10 s are inclusive (the reference is held to the
        // millisecond).
        assert_eq!(check(4 * SECOND_NS - 1, 900, 0), (true, 0));
        assert_eq!(check(4 * SECOND_NS, 66, 0), (true, 0));
        assert_eq!(check(4 * SECOND_NS, 67, 0), (false, 1));
        assert_eq!(check(10 * SECOND_NS, 166, 0), (true, 0));
        assert_eq!(check(10 * SECOND_NS, 167, 0), (false, 1));
        assert_eq!(check(10 * SECOND_NS + 1_000_000, 900, 0), (true, 0));
    }

    // REQ: OA-CA-064
    // REQ: OA-CA-065
    #[test]
    fn the_drift_of_a_known_rate_is_three_sigma_with_a_floor_of_500_feet_a_minute() {
        // Variance in (ft/s)^2: sigma 2 ft/s is 120 ft/min, three sigma 360, under the floor.
        assert_eq!(known_rate_drift_fpm(4.0), 500);
        assert_eq!(known_rate_drift_fpm(0.0), 500);
        // Three sigma 540 ft/min at sigma 3 ft/s, 1,800 at sigma 10, and the floor at its edge.
        assert_eq!(known_rate_drift_fpm(9.0), 540);
        assert_eq!(known_rate_drift_fpm(100.0), 1_800);
        // Rounded up to the next whole foot a minute; held in the field.
        assert_eq!(known_rate_drift_fpm(9.01), 541);
        assert_eq!(known_rate_drift_fpm(1.0e9), u16::MAX);
    }

    // REQ: OA-CA-065
    #[test]
    fn a_track_of_unknown_rate_carries_the_rate_its_aircraft_reported_and_no_other(
    ) -> Result<(), String> {
        let mut s = new_surveillance();
        let base = 1_893_456_780 * SECOND_NS;
        rated(&mut s, 7, base, -4_000);
        let newest = [LiveRow {
            address: 7,
            order: 0,
            newest_ns: base + 5 * SECOND_NS,
        }];
        let row_of = |s: &Surveillance, var_fps2: f32, at_ns: i64| -> Result<CaTrack, String> {
            let mut out = output_new(1);
            oa_track::output_push(&mut out, &rate_row(O_HAS_ALT, -600.0, var_fps2));
            let mut prepared = PreparedFrameRows {
                snapshot: output_new(1),
                ca_rows: Vec::new(),
                tracks: Vec::new(),
                flags: Vec::new(),
                msaw_rows: Vec::new(),
                msaw_altitude_source_unknown: 0,
                ca_rate_unknown_rows: 0,
                ca_rate_unknown_causes: [0; RATE_CAUSES],
                ca_rate_outcomes: [0; RATE_OUTCOMES],
                msaw_rate_unknown_rows: 0,
                duplicate_rows_replaced: 0,
                live_without_row: Vec::new(),
                live_now: Vec::new(),
            };
            append_current_track_row(s, at_ns, &out, &newest, 7, 0, &mut prepared)?;
            Ok(prepared.ca_rows[0])
        };
        // The tracker's rate is unknown (a large variance): the reported one goes with the row, at
        // 25 seconds and not after.
        let unknown = row_of(&s, 180.0, base + 25 * SECOND_NS)?;
        assert!(unknown.vrate_fpm.is_nan());
        assert_eq!(
            (unknown.report_rate_q4, unknown.bound_fpm),
            (-1_000, 12_500)
        );
        let late = row_of(&s, 180.0, base + 25 * SECOND_NS + 1)?;
        assert_eq!(late.report_rate_q4, oa_ca::NO_REPORT_RATE);
        // The tracker's rate is known: the row has none of it.
        let known = row_of(&s, 1.0, base + 25 * SECOND_NS)?;
        assert_eq!(known.vrate_fpm, -600.0);
        assert_eq!(known.report_rate_q4, oa_ca::NO_REPORT_RATE);
        // An aircraft the shell has widened the bound of keeps the bound and no interval.
        keep_reported_rate(&mut s, 7, base + 9 * SECOND_NS, Some(-19_264));
        keep_reported_rate(&mut s, 7, base + 10 * SECOND_NS, Some(-19_264));
        let fast = row_of(&s, 180.0, base + 10 * SECOND_NS)?;
        assert_eq!(
            (fast.bound_fpm, fast.report_rate_q4),
            (23_117, oa_ca::NO_REPORT_RATE)
        );
        Ok(())
    }

    // REQ: OA-REG-028
    #[test]
    fn the_baro_table_at_capacity_counts_a_new_aircraft_and_still_updates_a_known_one() {
        // A capacity of 3: 2 entries leave room, 3 fill it, a 4th aircraft finds no room.
        let mut s = new_surveillance();
        s.profile.max_baro_evidence = 3;
        note_baro_evidence(&mut s, 1, SECOND_NS, 1_000, None);
        note_baro_evidence(&mut s, 2, SECOND_NS, 2_000, None);
        assert_eq!((s.baro_seen.len(), s.baro_table_full), (2, 0));
        note_baro_evidence(&mut s, 3, SECOND_NS, 3_000, None);
        assert_eq!((s.baro_seen.len(), s.baro_table_full), (3, 0));
        note_baro_evidence(&mut s, 4, SECOND_NS, 4_000, None);
        assert_eq!((s.baro_seen.len(), s.baro_table_full), (3, 1));
        assert!(!s.baro_seen.contains_key(&4));
        // A known aircraft at capacity: a newer report replaces, an older or equal one does not.
        note_baro_evidence(&mut s, 2, 2 * SECOND_NS, 2_500, None);
        let mut own = oa_msaw::OwnRate::new(SECOND_NS, 2_000, None);
        own.note(2 * SECOND_NS, 2_500, None);
        assert_eq!(s.baro_seen[&2], BaroEvidence { own });
        note_baro_evidence(&mut s, 2, 2 * SECOND_NS, 9_999, None);
        note_baro_evidence(&mut s, 2, SECOND_NS, 9_999, None);
        assert_eq!(s.baro_seen[&2].alt_ft(), 2_500);
        assert_eq!((s.baro_seen.len(), s.baro_table_full), (3, 1));
        // Room made by pruning is used again.
        let now = 2 * SECOND_NS + BARO_EVIDENCE_MAX_AGE_NS + 1;
        prune_baro_evidence(&mut s.baro_seen, now);
        assert_eq!(s.baro_seen.len(), 0);
        note_baro_evidence(&mut s, 4, now, 4_000, None);
        assert_eq!((s.baro_seen.len(), s.baro_table_full), (1, 1));
    }

    // REQ: OA-REG-028
    #[test]
    fn baro_evidence_is_dropped_only_once_older_than_the_longest_age_any_consumer_accepts() {
        // MSAW's stale hold is at most MAX_LOOK_AHEAD_S = 600 s, so the limit is 600e9 ns.
        assert_eq!(BARO_EVIDENCE_MAX_AGE_NS, 600_000_000_000);
        let now = 1_000 * SECOND_NS;
        let mut s = new_surveillance();
        for (address, age_ns) in [
            (1, BARO_EVIDENCE_MAX_AGE_NS - 1),
            (2, BARO_EVIDENCE_MAX_AGE_NS),
            (3, BARO_EVIDENCE_MAX_AGE_NS + 1),
            (4, 0),
        ] {
            note_baro_evidence(&mut s, address, now - age_ns, 1_000, None);
        }
        // Evidence dated after `now` is kept (the row builder refuses it by name).
        note_baro_evidence(&mut s, 5, now + SECOND_NS, 1_000, None);
        prune_baro_evidence(&mut s.baro_seen, now);
        let kept: Vec<u32> = s.baro_seen.keys().copied().collect();
        assert_eq!(kept, vec![1, 2, 4, 5]);
    }

    fn msaw_row_with_evidence(
        predicted_ft: f32,
        evidence: Option<BaroEvidence>,
    ) -> oa_msaw::MsawTrack {
        let s = {
            let mut s = new_surveillance();
            if let Some(evidence) = evidence {
                s.baro_seen.insert(1, evidence);
            }
            s
        };
        let mut row = rate_row(O_HAS_ALT, 0.0, 1.0);
        row.alt_ft = predicted_ft;
        let mut prepared = PreparedFrameRows {
            snapshot: output_new(1),
            ca_rows: Vec::new(),
            tracks: Vec::new(),
            flags: Vec::new(),
            msaw_rows: Vec::new(),
            msaw_altitude_source_unknown: 0,
            ca_rate_unknown_rows: 0,
            ca_rate_unknown_causes: [0; RATE_CAUSES],
            ca_rate_outcomes: [0; RATE_OUTCOMES],
            msaw_rate_unknown_rows: 0,
            duplicate_rows_replaced: 0,
            live_without_row: Vec::new(),
            live_now: Vec::new(),
        };
        append_msaw_track(&s, 10 * SECOND_NS, 1, row, 100.0, &mut prepared).expect("msaw row");
        prepared.msaw_rows[0]
    }

    // REQ: OA-MSAW-081
    #[test]
    fn msaw_is_given_the_lower_of_the_measured_and_the_predicted_altitude_at_the_measurement_age() {
        // Measured at 4 s, judged at 10 s: age 6 s. The tracker predicts 5,000 ft at 10 s.
        let at = |measured_ft| BaroEvidence {
            own: oa_msaw::OwnRate::new(4 * SECOND_NS, measured_ft, None),
        };
        // Climber: measured 4,000 < predicted 5,000, so 4,000 (the climb was never measured).
        let row = msaw_row_with_evidence(5_000.0, Some(at(4_000)));
        assert_eq!((row.alt_ft, row.alt_age_s), (4_000.0, 6.0));
        // One foot either side: measured 4,999 gives 4,999; measured 5,001 gives the predicted 5,000.
        assert_eq!(
            msaw_row_with_evidence(5_000.0, Some(at(4_999))).alt_ft,
            4_999.0
        );
        assert_eq!(
            msaw_row_with_evidence(5_000.0, Some(at(5_001))).alt_ft,
            5_000.0
        );
        // Descender: measured 6,000 > predicted 5,000, so the prediction, 5,000.
        let row = msaw_row_with_evidence(5_000.0, Some(at(6_000)));
        assert_eq!((row.alt_ft, row.alt_age_s), (5_000.0, 6.0));
        // Level: both 5,000, so 5,000.
        assert_eq!(
            msaw_row_with_evidence(5_000.0, Some(at(5_000))).alt_ft,
            5_000.0
        );
        // No evidence: the altitude and its age are unknown, never the prediction.
        let row = msaw_row_with_evidence(5_000.0, None);
        assert!(row.alt_ft.is_nan() && row.alt_age_s.is_nan());
        // A prediction that is not a number is not turned into the measurement.
        assert!(msaw_row_with_evidence(f32::NAN, Some(at(4_000)))
            .alt_ft
            .is_nan());
    }

    #[test]
    fn wrong_source_and_negative_source_time_do_not_change_feed_health() {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin first frame");
        let mut wrong_source = position(SECOND_NS, SECOND_NS, 0x123456, 1);
        wrong_source.source = SourceKind::Route;
        assert!(surveillance_event(&mut s, &wrong_source).is_err());
        let negative_source = position(SECOND_NS, -1, 0x123456, 2);
        assert!(surveillance_event(&mut s, &negative_source).is_err());
        assert_eq!(s.seen, [None; 5]);
        assert_eq!(s.track_measurement_seen_ns, None);
    }

    #[test]
    fn invalid_position_does_not_refresh_feed_or_tracker_health() {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin first frame");
        let bad_address = position(SECOND_NS, SECOND_NS, u32::MAX, 1);
        assert_eq!(
            surveillance_stage_event(&s, &bad_address),
            Err(SurveillanceStageError::InvalidPosition)
        );
        assert!(surveillance_event(&mut s, &bad_address).is_err());
        assert_eq!(s.seen[0], None);
        assert_eq!(s.track_measurement_seen_ns, None);
        assert_eq!(s.measurement_rejections, 0);
    }

    // REQ: OA-DSP-146
    #[test]
    fn an_output_that_cannot_be_built_is_the_raw_picture_and_the_session_goes_on() {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin first frame");
        s.drain.overflow = 1;
        // The finish does not fail: the frame is the raw picture, counted and logged, and the
        // session takes events and the next frame.
        let frame = surveillance_finish(&mut s, None).expect("a frame, drawn raw");
        assert_eq!(
            frame.track_product,
            ProductAvailability::Withheld(ProductUnavailableReason::TrackingFailed)
        );
        assert!(!s.failed);
        assert_eq!(s.raw.counts().build_faults, 1);
        assert!(surveillance_pixels(&s).is_ok());
        s.drain.overflow = 0;
        surveillance_begin(&mut s, 2 * SECOND_NS).expect("next frame");
        surveillance_event(&mut s, &position(2 * SECOND_NS, 2 * SECOND_NS, 0x123456, 1))
            .expect("event");
    }

    // A finish that fails after the frame's rows are built still poisons the session: nothing more
    // is taken, and the frame is not retried or drawn.
    // REQ: OA-DSP-146
    #[test]
    fn failed_finish_poison_blocks_new_events_retries_and_pixels() {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin first frame");
        // The frame's products fail after its rows were built, which is not a lack of room.
        s.test_products_error = true;
        assert!(surveillance_finish(&mut s, None).is_err());
        assert_eq!(s.raw.counts().build_faults, 0);
        assert!(surveillance_event(&mut s, &position(SECOND_NS, SECOND_NS, 0x123456, 1)).is_err());
        assert!(surveillance_finish(&mut s, None).is_err());
        assert!(surveillance_begin(&mut s, 2 * SECOND_NS).is_err());
        assert!(surveillance_pixels(&s).is_err());
    }

    #[test]
    fn duplicate_same_tick_rows_replace_by_last_index_and_are_countable() {
        let mut latest = BTreeMap::new();
        assert!(!replace_latest_row(&mut latest, 0x123456, 3, MAX_TRACKS).expect("first address"));
        assert!(replace_latest_row(&mut latest, 0x123456, 7, MAX_TRACKS).expect("replacement"));
        assert_eq!(latest.get(&0x123456), Some(&7));
    }

    // REQ: OA-REG-004
    #[test]
    fn finished_ca_episodes_and_altitude_loss_are_captured_once_per_cycle() {
        let mut s = new_surveillance();
        let track = |addr, alt_ft| CaTrack {
            lat_deg: 41.0,
            lon_deg: -87.0,
            addr,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
        };
        let rows = [track(0x123456, 10_000.0), track(0x123457, 10_000.0)];
        ca_cycle(
            &mut s.ca,
            SECOND_NS,
            &rows,
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        assert_eq!(
            ca_open(&s.ca).len(),
            1,
            "coincident level aircraft conflict"
        );
        assert_eq!(capture_ca_logs(&mut s), (vec![], vec![]));
        let rows = [track(0x123456, f32::NAN), track(0x123457, 10_000.0)];
        let cycle = ca_cycle(
            &mut s.ca,
            2 * SECOND_NS,
            &rows,
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        assert_eq!(cycle.stats.alt_lost, 1);
        let (closed, lost) = capture_ca_logs(&mut s);
        assert!(closed.is_empty());
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].addr, 0x123456);
        assert_eq!(lost[0].t_ns, 2 * SECOND_NS);
        let cycle = ca_cycle(
            &mut s.ca,
            5 * SECOND_NS,
            &[],
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        assert_eq!(cycle.stats.closed, 1);
        let (closed, lost) = capture_ca_logs(&mut s);
        assert_eq!(closed.len(), 1);
        assert_eq!((closed[0].addr_a, closed[0].addr_b), (0x123456, 0x123457));
        assert_eq!(closed[0].start_ns, SECOND_NS);
        assert!(lost.is_empty());
        ca_cycle(
            &mut s.ca,
            6 * SECOND_NS,
            &[],
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        assert_eq!(capture_ca_logs(&mut s), (vec![], vec![]));
        assert_eq!(s.alerts.capacity, MAX_PAIRS);
        assert_eq!(s.events.capacity, MAX_TRACKS);
    }

    #[test]
    fn withheld_ca_product_retains_suppressed_open_or_closed_alert_state() {
        let mut s = new_surveillance();
        let addresses = [0x123456, 0x123457, 0x123458, 0x123459];
        surveillance_begin(&mut s, SECOND_NS).expect("begin first surveillance scan");
        for address in addresses {
            let mut event = position(SECOND_NS, SECOND_NS, address, 1);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("first scan report is admitted");
        }
        surveillance_finish(&mut s, None).expect("first scan completes");

        let receipt_ns = 2 * SECOND_NS;
        surveillance_begin(&mut s, receipt_ns).expect("begin confirming surveillance scan");
        let mut policy = oa_safety::inhibit::inhibit_config_none();
        policy.max_alert_suppression_ns = Some(5 * SECOND_NS);
        oa_safety::inhibit::pair_suppress_create(
            &mut s.inhibits,
            &policy,
            &oa_safety::inhibit::PairSuppressRequest {
                addr_a: 0x123456,
                addr_b: 0x123457,
                alert_start_ns: receipt_ns,
                start_ns: receipt_ns,
                end_ns: 5 * SECOND_NS,
                text: oa_safety::inhibit::AlertControlText {
                    reason: "SECTOR COORDINATION",
                    author: "SUP A",
                },
            },
            receipt_ns,
        )
        .expect("explicit pair suppression is admitted before the scan");
        let control_id = oa_safety::inhibit::pair_suppressions(&s.inhibits)
            .last()
            .map(|control| control.id)
            .expect("accepted pair control is retained");
        for address in addresses {
            let mut event = position(receipt_ns, receipt_ns, address, 2);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("confirming scan report is admitted");
        }
        let frame = surveillance_finish_with_visibility(
            &mut s,
            None,
            false,
            Some(ProductUnavailableReason::OperatorSelectedFlightDataOnly),
        )
        .expect("withheld product carries actual surveillance state");
        assert_eq!(
            frame.ca_product,
            ProductAvailability::Withheld(ProductUnavailableReason::OperatorSelectedFlightDataOnly)
        );
        let suppressed_pair = frame
            .ca_suppressed
            .iter()
            .find(|audit| {
                (audit.addr_a, audit.addr_b, audit.alert_start_ns)
                    == (0x123456, 0x123457, receipt_ns)
            })
            .expect("withheld frame retains the suppressed pair audit");
        assert_eq!(suppressed_pair.inhibition_id, control_id);
        assert!(frame
            .ca_open
            .iter()
            .all(|alert| (alert.addr_a, alert.addr_b)
                != (suppressed_pair.addr_a, suppressed_pair.addr_b)));
        assert!(frame.ca_open.iter().any(|alert| {
            (alert.addr_a, alert.addr_b) == (0x123458, 0x123459)
                && alert.flags & oa_ca::AF_SUPPRESSED == 0
        }));
        let accounted = frame
            .ca_open
            .len()
            .checked_add(frame.ca_closed.len())
            .and_then(|count| count.checked_add(frame.ca_altitude_lost.len()))
            .and_then(|count| count.checked_add(frame.ca_suppressed.len()))
            .expect("withheld alert count adds without overflow");
        assert_eq!(usize::try_from(frame.withheld_ca_records), Ok(accounted));
    }

    #[test]
    fn withheld_ca_frame_exports_closed_and_altitude_lost_alert_details() {
        let mut s = new_surveillance();
        let track = |addr, alt_ft| CaTrack {
            lat_deg: 41.0,
            lon_deg: -87.0,
            addr,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
        };
        let initial = [track(0x123456, 10_000.0), track(0x123457, 10_000.0)];
        ca_cycle(
            &mut s.ca,
            SECOND_NS,
            &initial,
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        let altitude_loss = [track(0x123456, f32::NAN), track(0x123457, 10_000.0)];
        let loss = ca_cycle(
            &mut s.ca,
            2 * SECOND_NS,
            &altitude_loss,
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        assert_eq!(loss.stats.alt_lost, 1);

        surveillance_begin(&mut s, 5 * SECOND_NS).expect("begin outage frame");
        let frame = surveillance_finish_with_visibility(
            &mut s,
            None,
            false,
            Some(ProductUnavailableReason::SurveillanceFeedUnavailable),
        )
        .expect("outage frame retains closed and altitude-loss details");
        assert_eq!(
            frame.ca_product,
            ProductAvailability::Withheld(ProductUnavailableReason::SurveillanceFeedUnavailable)
        );
        assert!(frame
            .ca_closed
            .iter()
            .any(|alert| alert.start_ns == SECOND_NS));
        assert!(frame
            .ca_altitude_lost
            .iter()
            .any(|event| event.addr == 0x123456 && event.t_ns == 2 * SECOND_NS));
        assert!(frame.withheld_ca_records >= 2);
    }

    fn assert_traffic_groups_avoid_warning(
        list: &mut DisplayList,
        projection: &Projection,
        targets: &oa_display::core::traffic::TargetColumns<'_>,
        groups: &mut Vec<BlockGroup>,
        first: TextBounds,
    ) {
        use oa_display::core::list::push_text;

        let obstacle_start = list.texts.x.len();
        push_text(
            list,
            (
                first.x0.saturating_add(2).saturating_mul(16),
                first.y0.saturating_add(2).saturating_mul(16),
            ),
            10,
            0,
            oa_display::core::palette::ALERT,
            oa_display::core::interaction::LAYER_INTERACTION,
            "MSAW W",
        )
        .expect("synthetic higher-priority warning");
        let mut counts = BlockCounts::default();
        assert_eq!(
            declutter_scope_blocks(
                list,
                projection,
                targets,
                &[],
                groups,
                Some(obstacle_start),
                &mut counts,
            )
            .expect("reposition retained traffic groups around warning"),
            0,
            "previously yielded map labels are not counted again"
        );
        // The symbols share a point, so the leader cap leaves room for at most the places the
        // warning and the other block do not take; a block with none is not placed and counted.
        let visible = |from: usize, to: usize| {
            (from..to)
                .any(|row| list.texts.len.get(row) != Some(&0))
                .then(|| block_bounds(list, from, to).ok())
                .flatten()
        };
        let shown = [visible(0, 3), visible(3, 6)];
        let placed = shown.iter().flatten().count();
        assert_eq!(counts.not_placed, 2 - placed);
        let warning = text_row_bounds(list, obstacle_start).expect("measured warning obstacle");
        for block in shown.iter().flatten() {
            assert_eq!(overlap_area(*block, warning), 0);
        }
        if let [Some(first_final), Some(second_final)] = shown {
            assert_eq!(overlap_area(first_final, second_final), 0);
        }
    }

    // Derivation: one target at the view centre draws its block beside the symbol. A row of the
    // furniture, on the block layer as the replay draws it, is put exactly on that block. Told
    // where the furniture is, the pass moves the block clear of it (no overlap, still placed);
    // told nothing, the same pass leaves the block on the row, so the keep-out is what moved it.
    // A row of the same layer outside the range is no obstacle: a block does not yield to a block.
    // REQ: OA-DSP-108, OA-DSP-109
    #[test]
    fn a_block_keeps_clear_of_the_furniture_rows_it_is_told_of() {
        use oa_display::core::list::{list_new, push_text};
        use oa_display::core::project::projection_new;
        use oa_display::core::traffic::{
            build_traffic, targets_new, targets_push, traffic_caps, Target, IDENT_OBSERVED,
            MAX_TRAIL, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(1).expect("one target slot");
        targets_push(
            &mut targets,
            &Target {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                alt_ft: 20_000,
                addr: 0x123456,
                ident_age_s: 0,
                r95_m: f32::NAN,
                trail: [(0, 0); MAX_TRAIL],
                callsign: *b"UAL1\0\0\0\0",
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: 0,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_OBSERVED,
            },
        )
        .expect("well-formed target");
        // Where the pass leaves the block with no furniture at all, then with a furniture row put
        // exactly there.
        let run = |at: Option<(i32, i32)>, keep_out: Option<(usize, usize)>| {
            let mut caps = traffic_caps(1, &NO_MARK).expect("caps");
            caps.texts += 2;
            caps.text_bytes += 32;
            let mut list = list_new(caps).expect("list");
            build_traffic(&mut list, &projection, &oa_geo::wgs84(), &targets, &NO_MARK)
                .expect("traffic");
            let block_rows = list.texts.x.len();
            if let Some(at) = at {
                push_text(
                    &mut list,
                    at,
                    10,
                    0,
                    oa_display::core::palette::TEXT,
                    LAYER_BLOCK,
                    "COAST 0",
                )
                .expect("furniture row");
            }
            let mut counts = BlockCounts::default();
            declutter_scope_blocks_keeping_out(
                &mut list,
                &projection,
                &targets_columns(&targets),
                &[],
                &mut Vec::new(),
                (None, keep_out.unwrap_or((0, 0))),
                &mut counts,
            )
            .expect("declutter");
            let block = block_bounds(&list, 0, block_rows).expect("the block survives");
            let overlap = at.map_or(0, |_| {
                let furniture = text_row_bounds(&list, block_rows).expect("furniture bounds");
                overlap_area(block, furniture)
            });
            (
                (list.texts.x[0], list.texts.y[0]),
                overlap,
                counts.not_placed,
                block_rows,
            )
        };
        let (rest, _, _, rows_after_block) = run(None, None);
        let (_, overlap, _, _) = run(Some(rest), None);
        assert!(
            overlap > 0,
            "without the keep-out the block stays on the row"
        );
        // The furniture row is the one after the block's rows.
        let (moved, overlap, not_placed, _) =
            run(Some(rest), Some((rows_after_block, rows_after_block + 1)));
        // The block moves to a clear place within the leader cap rather than on the row or away.
        assert_eq!((overlap, not_placed), (0, 0));
        assert_ne!(moved, rest, "the block moved off the row");
        // A range that does not hold the row is no keep-out.
        let (_, overlap, _, _) = run(
            Some(rest),
            Some((rows_after_block + 1, rows_after_block + 2)),
        );
        assert!(overlap > 0, "a row outside the range is no obstacle");
    }

    // Derivation: the priority obstacles are the non-map text rows from the start row on, never
    // block-layer rows and, before the start, only the inhibition caption and the emergency word.
    // The furniture range adds its rows whatever their layer and position: a block-layer row inside
    // the range and a leader-layer row before the start are both obstacles, and the rows next to
    // them (one before the range, one at its end) are not.
    // REQ: OA-DSP-108, OA-DSP-109
    #[test]
    fn the_furniture_range_adds_exactly_its_rows_to_the_priority_obstacles() {
        use oa_display::core::list::{list_new, push_text, ListCaps};
        use oa_display::core::traffic::LAYER_LEADER;
        let mut list = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 6,
            text_bytes: 64,
        })
        .expect("six rows");
        for (k, layer) in [
            LAYER_BLOCK,
            LAYER_BLOCK,
            LAYER_LEADER,
            LAYER_BLOCK,
            LAYER_LEADER,
            LAYER_BLOCK,
        ]
        .into_iter()
        .enumerate()
        {
            push_text(
                &mut list,
                (i32::try_from(k).unwrap() * 3200, 160),
                10,
                0,
                oa_display::core::palette::TEXT,
                layer,
                "ROW",
            )
            .expect("row");
        }
        let rows = |keep_out| collect_priority_text_bounds(&list, 4, keep_out).unwrap();
        // Start 4: rows 4 (leader) is an obstacle by position; 5 is a block row.
        assert_eq!(rows((0, 0)).len(), 1);
        // Range rows 1..4: row 1 (block), 2 (leader, before the start) and 3 (block) join row 4.
        assert_eq!(rows((1, 4)).len(), 4);
        // The end is exclusive and the first is inclusive.
        assert_eq!(rows((2, 3)).len(), 2);
        assert_eq!(rows((3, 3)).len(), 1);
    }

    // Derivation: of six rows (block, block, leader, block, leader, block) with the pass starting
    // at row 4, the obstacles for every range `[first, end)` from 0 to 6 are row 4 (the one
    // non-block row from the start) and the rows first up to but not including end, whatever their
    // layer, and no other. Checked row by row against the rows' own positions, 200 px apart.
    // Mutation killed: first exclusive, end inclusive, either bound off by one, or the range
    // dropped for an empty one.
    // REQ: OA-DSP-108, OA-DSP-109
    #[test]
    fn the_keep_out_range_is_exactly_the_rows_from_first_up_to_end() {
        use oa_display::core::list::{list_new, push_text, ListCaps};
        use oa_display::core::traffic::LAYER_LEADER;
        let mut list = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 6,
            text_bytes: 64,
        })
        .expect("six rows");
        for (k, layer) in [
            LAYER_BLOCK,
            LAYER_BLOCK,
            LAYER_LEADER,
            LAYER_BLOCK,
            LAYER_LEADER,
            LAYER_BLOCK,
        ]
        .into_iter()
        .enumerate()
        {
            push_text(
                &mut list,
                (i32::try_from(k).unwrap() * 3200, 160),
                10,
                0,
                oa_display::core::palette::TEXT,
                layer,
                "ROW",
            )
            .expect("row");
        }
        for first in 0..=6usize {
            for end in 0..=6usize {
                let got: Vec<i32> = collect_priority_text_bounds(&list, 4, (first, end))
                    .unwrap()
                    .iter()
                    .map(|b| (b.x0 + 2) / 200)
                    .collect();
                let mut want: Vec<i32> = (0..6usize)
                    .filter(|&row| row == 4 || (row >= first && row < end))
                    .map(|row| i32::try_from(row).unwrap())
                    .collect();
                want.sort_unstable();
                let mut got = got;
                got.sort_unstable();
                assert_eq!(got, want, "range {first}..{end}");
            }
        }
    }

    // Mutation killed: prefilter a 320px fallback label using only the old 160px ring.
    // REQ: OA-REG-019
    #[test]
    fn fallback_ring_map_label_stays_in_and_farther_label_stays_out_of_candidates() {
        use oa_display::core::list::{list_new, push_text, ListCaps};

        let mut list = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 2,
            text_bytes: 5,
        })
        .expect("two map-label rows");
        let fallback_row = list.texts.x.len();
        push_text(
            &mut list,
            (722 * 16, 66 * 16),
            10,
            0,
            oa_display::core::palette::TEXT,
            LAYER_TEXT,
            "25",
        )
        .expect("label on the fallback ring");
        let farther_row = list.texts.x.len();
        push_text(
            &mut list,
            (757 * 16, 66 * 16),
            10,
            0,
            oa_display::core::palette::TEXT,
            LAYER_TEXT,
            "FAR",
        )
        .expect("label just outside fallback extent");

        let source_rows = collect_map_text_rows(&list).expect("source map text rows");
        let candidates = map_rows_near_block(&source_rows, (400 * 16, 400 * 16), 34, 16);
        let fallback_box = TextBounds {
            x0: 720,
            y0: 64,
            x1: 754,
            y1: 80,
        };
        let retained = candidates
            .iter()
            .find(|(row, _)| *row == fallback_row)
            .map(|(_, bounds)| *bounds)
            .expect("fallback-ring label remains a yield candidate");
        assert!(overlap_area(retained, fallback_box) > 0);
        assert!(!candidates.iter().any(|(row, _)| *row == farther_row));
    }

    // Mutation killed: add warning overlap into normal area cost, allowing ordinary clutter to beat it.
    // REQ: OA-REG-019
    #[test]
    fn priority_warning_avoidance_beats_larger_ordinary_overlap() {
        use oa_display::core::project::projection_new;

        let projection = projection_new(410_000_000, -870_000_000, 60.0, 250, 250, 0)
            .expect("synthetic chooser view");
        // Every place of the three nearer rings, the first of them (east, 30 px out) holding the
        // warning; the 160 px and outer rings lie outside the view.
        let center = (125 * 16, 125 * 16);
        let candidate_boxes: Vec<TextBounds> = (0..24)
            .map(|bit| place_candidate(center, 30, 15, bit))
            .collect();
        let warning = [TextBounds {
            x0: candidate_boxes[0].x0 + 10,
            y0: candidate_boxes[0].y0 + 5,
            x1: candidate_boxes[0].x0 + 11,
            y1: candidate_boxes[0].y0 + 6,
        }];
        let ordinary = &candidate_boxes[1..];
        let chosen = choose_block_bounds(
            (125 * 16, 125 * 16),
            30,
            15,
            BlockPlacementObstacles {
                placed: ordinary,
                priority: &warning,
            },
            &[],
            &[],
            &projection,
        );
        assert_eq!(overlap_area(chosen, warning[0]), 0);
        assert!(ordinary
            .iter()
            .any(|&bounds| overlap_area(chosen, bounds) > 0));
    }

    // Mutation killed: suppressing every row after a successful full-block placement removes required traffic detail.
    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn dense_airport_traffic_blocks_reposition_without_losing_targets() {
        use oa_display::core::list::{list_new, push_text, ListCaps};
        use oa_display::core::project::projection_new;
        use oa_display::core::raster::{frame_len, rasterize, FrameSpec};
        use oa_display::core::traffic::caps_add;
        use oa_display::core::traffic::{
            build_traffic, targets_new, targets_push, traffic_caps, Target, IDENT_UNKNOWN,
            NO_IDENT, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(2).expect("two target slots");
        for (address, latitude, callsign) in [
            (0x123456, 410_000_000, *b"UAL001\0\0"),
            (0x123457, 410_000_100, *b"UAL002\0\0"),
        ] {
            targets_push(
                &mut targets,
                &Target {
                    lat_e7: latitude,
                    lon_e7: -870_000_000,
                    alt_ft: 20_000,
                    addr: address,
                    ident_age_s: u32::MAX,
                    r95_m: f32::NAN,
                    trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
                    callsign,
                    track_ddeg: NO_U16,
                    gs_dkt: NO_U16,
                    reacq_age_s: NO_REACQ,
                    meas_age_s: 0,
                    ident: NO_IDENT,
                    flags: 0,
                    vrate_fpm: 0,
                    trail_len: 0,
                    ident_state: IDENT_UNKNOWN,
                },
            )
            .expect("well-formed target");
        }
        let style = NO_MARK;
        let caps = caps_add(
            &traffic_caps(2, &style).expect("traffic list capacity"),
            &ListCaps {
                lines: 0,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 2,
                text_bytes: 16,
            },
        )
        .expect("map label capacity");
        let mut list = list_new(caps).expect("bounded display list");
        let ellipsoid = oa_geo::wgs84();
        build_traffic(&mut list, &projection, &ellipsoid, &targets, &style)
            .expect("initial traffic render");
        let centers = [
            project(&projection, 410_000_000, -870_000_000).expect("first target projects"),
            project(&projection, 410_000_100, -870_000_000).expect("second target projects"),
        ];
        let first_before = block_bounds(&list, 0, 3).expect("first measured block");
        let second_before = block_bounds(&list, 3, 6).expect("second measured block");
        assert!(overlap_area(first_before, second_before) > 0);
        let map_label_row = list.texts.x.len();
        // In the standard place of the first block, east of its symbol and 30 px out.
        let label_x = centers[0].0.saturating_add(30 * 16 + 3 * 16);
        let label_y = centers[0].1.saturating_sub(4 * 16);
        push_text(
            &mut list,
            (label_x, label_y),
            10,
            0,
            oa_display::core::palette::TEXT,
            LAYER_TEXT,
            "FIXA",
        )
        .expect("synthetic nearby airport-area fix label");
        let spec = FrameSpec {
            width: 800,
            height: 600,
            stride: 3200,
        };
        let text_rows_before = list.texts.x.len();
        let mut before = vec![0; frame_len(&spec)];
        rasterize(&list, &spec, &mut before).expect("baseline synthetic raster");

        let mut groups = Vec::new();
        let mut counts = BlockCounts::default();
        let first_yielded = declutter_scope_blocks(
            &mut list,
            &projection,
            &targets_columns(&targets),
            &[],
            &mut groups,
            None,
            &mut counts,
        )
        .expect("layout all visible traffic blocks");
        assert_eq!(first_yielded, 1);
        // The two symbols are on one point: the second block goes to a place within the leader cap
        // that the first block does not take, the search going past the places out of reach.
        assert_eq!(counts, BlockCounts::default());
        let mut visible = 0;
        for group in &groups {
            let (start, end) = block_group_text_span(group).expect("cached full-block span");
            assert!(end - start >= 2, "full data block has its rendered rows");
            let shown = (start..end).all(|row| list.texts.len.get(row) != Some(&0));
            let hidden = (start..end).all(|row| list.texts.len.get(row) == Some(&0));
            assert!(shown || hidden, "a block is placed whole or not at all");
            visible += usize::from(shown);
        }
        assert_eq!(visible, 2, "both full blocks are placed within the cap");
        let first_after = block_bounds(&list, 0, 3).expect("first block remains");
        let second_after = block_bounds(&list, 3, 6).expect("second block remains");
        assert_eq!(overlap_area(first_after, second_after), 0);
        assert_eq!(
            list.texts.len.get(map_label_row),
            Some(&0),
            "mandatory traffic makes the conflicting map label yield"
        );
        assert_eq!(
            list.texts.x.len(),
            text_rows_before,
            "both targets and the map label remain accounted for"
        );
        let mut after = vec![0; frame_len(&spec)];
        rasterize(&list, &spec, &mut after).expect("decluttered synthetic raster");
        assert_ne!(
            before, after,
            "placement changes the raster while retaining traffic rows"
        );

        assert_traffic_groups_avoid_warning(
            &mut list,
            &projection,
            &targets_columns(&targets),
            &mut groups,
            first_after,
        );
    }

    // Two full blocks that overlap are laid out apart; each leader line must then run from its own
    // symbol to the block's new place (it used to stay where the block was drawn first, joined to
    // nothing). Derivation: the leader starts 8 px from the symbol centre on the way to the block's
    // box and ends on the box, so its end is within a pixel of the box and its start 8 px out.
    // REQ: OA-REG-085, OA-DSP-100
    #[test]
    fn a_moved_block_keeps_a_leader_line_from_its_symbol_to_it() {
        moved_blocks_are_joined_to_their_symbols(1, 2, 10_000_000);
    }

    // A block the traffic build drew on its symbol has no leader line; the declutter that moves
    // it away gives it one, so no block is left apart from its symbol.
    // REQ: OA-REG-085
    #[test]
    fn a_block_drawn_on_its_symbol_gets_a_leader_line_when_it_moves_away() {
        moved_blocks_are_joined_to_their_symbols(0, 0, 10_000_000);
    }

    // A target drawn with its alert tag alone (symbol only) has no block for the declutter to place,
    // but its tag sits above the place its leader line ends at; the leader is joined to the tag.
    // REQ: OA-REG-085
    #[test]
    fn a_target_drawn_with_a_tag_alone_has_its_leader_line_end_at_the_tag() {
        use oa_display::core::list::{list_new, ListCaps};
        use oa_display::core::project::projection_new;
        use oa_display::core::traffic::{
            block_leader, build_traffic_marked, caps_add, targets_new, targets_push, traffic_caps,
            AlertState, BlockAlertMark, BlockMarks, Target, TrafficBlockDetail, TrafficBlockPolicy,
            TrafficGround, IDENT_UNKNOWN, NO_IDENT, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(1).expect("a target slot");
        targets_push(
            &mut targets,
            &Target {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                alt_ft: oa_display::core::traffic::NO_ALT,
                addr: 0x123456,
                ident_age_s: u32::MAX,
                r95_m: f32::NAN,
                trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
                callsign: [0; 8],
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: NO_IDENT,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_UNKNOWN,
            },
        )
        .expect("well-formed target");
        let style = DEFAULT_STYLE;
        let empty = ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        };
        let caps = caps_add(&traffic_caps(1, &style).expect("capacity"), &empty).expect("caps");
        let mut list = list_new(caps).expect("bounded display list");
        let mut spans = oa_display::core::traffic::block_spans_new(1);
        let policy = [TrafficBlockPolicy {
            address: 0x123456,
            detail: TrafficBlockDetail::SymbolOnly,
            flight_callsign: None,
            ground: TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        }];
        let alerts = [BlockAlertMark {
            address: 0x123456,
            conflict: AlertState::Acknowledged,
            terrain: AlertState::None,
            altitude: AlertState::None,
            route: AlertState::None,
        }];
        build_traffic_marked(
            &mut list,
            &projection,
            &oa_geo::wgs84(),
            &targets,
            &style,
            &mut spans,
            &BlockMarks {
                policy: Some(&policy),
                alerts: &alerts,
                ..BlockMarks::default()
            },
        )
        .expect("traffic render");
        let columns = targets_columns(&targets);
        let symbol_only = [0x123456];
        let pass = BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &symbol_only,
            spans: &spans,
            obstacle_start: None,
            keep_out: (0, 0),
        };
        let (start, rows) = block_span(&spans, 0).expect("the tag row");
        let tag = block_bounds(&list, start, start + rows).expect("tag bounds");
        let row = block_leader(&spans, 0).expect("a leader line");
        let gap_to_tag = |list: &DisplayList| {
            let gap = |p: i32, lo: i32, hi: i32| f64::from((lo * 16 - p).max(p - hi * 16).max(0));
            oa_math::hypot(
                gap(list.lines.x1[row], tag.x0, tag.x1),
                gap(list.lines.y1[row], tag.y0, tag.y1),
            ) / 16.0
        };
        assert!(
            gap_to_tag(&list) > 8.0,
            "drawn first, the leader ends away from the tag"
        );
        join_tag_only_blocks(&mut list, &pass, &mut LeaderRows::default()).expect("joined");
        assert!(gap_to_tag(&list) <= 1.0, "the leader ends at the tag");
    }

    // A place is in reach of the symbol when the nearest point of its box is within 160 px: every
    // place of the 60 px ring, the four 160 px places straight out, and no other. The count is
    // exact at the edge: 160 px straight out is in reach, 161 is not, and a diagonal is in reach
    // up to 113 px (113 * 1.414 = 159.8) and not at 114.
    // REQ: OA-REG-085
    #[test]
    fn a_place_is_in_reach_up_to_the_leader_cap_by_the_nearest_point_of_its_box() {
        for (dx, dy) in BLOCK_PLACEMENT_DIRECTIONS {
            assert!(place_in_reach(dx, dy, 60), "{dx},{dy} at 60");
            assert!(!place_in_reach(dx, dy, 320), "{dx},{dy} at 320");
            assert_eq!(
                place_in_reach(dx, dy, 160),
                dx == 0 || dy == 0,
                "{dx},{dy} at 160"
            );
        }
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            assert!(place_in_reach(dx, dy, 160));
            assert!(!place_in_reach(dx, dy, 161));
        }
        for (dx, dy) in [(1, 1), (-1, 1), (1, -1), (-1, -1)] {
            assert!(place_in_reach(dx, dy, 113));
            assert!(!place_in_reach(dx, dy, 114));
        }
    }

    /// Every place of a block `w` by `h` about `center` that is in reach, as a placed block, so
    /// that only the places out of reach are free.
    fn every_place_in_reach(center: (i32, i32), w: i32, h: i32) -> Vec<TextBounds> {
        (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .filter(|&bit| {
                let (dx, dy) = BLOCK_PLACEMENT_DIRECTIONS[bit % BLOCK_PLACEMENT_DIRECTIONS.len()];
                let slot = bit / BLOCK_PLACEMENT_DIRECTIONS.len();
                let distance = BLOCK_PLACEMENT_BASE_DISTANCES_PX
                    .get(slot)
                    .copied()
                    .unwrap_or(BLOCK_PLACEMENT_FALLBACK_PX);
                place_in_reach(dx, dy, distance)
            })
            .map(|bit| place_candidate(center, w, h, bit))
            .collect()
    }

    // The cap is in the search: a place out of reach is skipped and the next in the order tried, so
    // a block goes to a nearer place in a later direction rather than to the 160 px diagonal that
    // comes first, and goes to none when every place in reach is taken. Uncapped, the same scene
    // gives the diagonal.
    // REQ: OA-REG-085
    #[test]
    fn the_leader_cap_skips_the_places_out_of_reach_in_the_search() {
        let projection = block_projection();
        let center = (400 * 16, 330 * 16);
        let (w, h) = (40, 20);
        let all = every_place_in_reach(center, w, h);
        let scene = brute(&all, &[], &[]);
        let diagonal = place_candidate(center, w, h, 25);
        assert_eq!(
            first_clear_block_bounds(center, w, h, &scene, &projection, (None, false)),
            Some(diagonal),
            "uncapped, the first diagonal place of the 160 px ring is clear"
        );
        assert_eq!(
            first_clear_block_bounds(center, w, h, &scene, &projection, (None, true)),
            None
        );
        // The same with the places the symbols and the view take given as a mask.
        assert_eq!(
            first_clear_block_bounds(center, w, h, &scene, &projection, (Some(0), true)),
            None
        );
        assert_eq!(
            first_clear_block_bounds(center, w, h, &scene, &projection, (Some(0), false)),
            Some(diagonal)
        );
        // The 60 px place to the south freed: capped, it is the first clear place.
        let freed: Vec<TextBounds> = all
            .iter()
            .copied()
            .filter(|&b| overlap_area(b, place_candidate(center, w, h, 20)) == 0)
            .collect();
        let scene = brute(&freed, &[], &[]);
        for taken in [None, Some(0)] {
            assert_eq!(
                first_clear_block_bounds(center, w, h, &scene, &projection, (taken, true)),
                Some(place_candidate(center, w, h, 20))
            );
            // Uncapped, the nearer place is the first clear one as well: the cap only matters
            // when every place in reach is taken.
            assert_eq!(
                first_clear_block_bounds(center, w, h, &scene, &projection, (taken, false)),
                Some(place_candidate(center, w, h, 20))
            );
        }
        // The shortened form's place is held to the cap as well: with only the 320 px places
        // clear, it takes one of them uncapped and none capped.
        let near: Vec<TextBounds> = (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .filter(|bit| bit / BLOCK_PLACEMENT_DIRECTIONS.len() != RINGS_WITH_OUTER - 1)
            .map(|bit| place_candidate(center, w, h, bit))
            .collect();
        let scene = brute(&near, &[], &[]);
        for (capped, far) in [(true, false), (false, true)] {
            let chosen = place_block_bounds(center, w, h, &scene, (false, capped), &projection);
            let reach = |b: TextBounds| {
                let gap = |p: i32, lo: i32, hi: i32| (lo * 16 - p).max(p - hi * 16).max(0);
                oa_math::hypot(
                    f64::from(gap(center.0, b.x0, b.x1)),
                    f64::from(gap(center.1, b.y0, b.y1)),
                ) / 16.0
            };
            assert_eq!(reach(chosen) > 160.0, far, "capped {capped}");
        }
    }

    /// The sample block of a target with an acknowledged `CA` tag row above it when `alert`, drawn
    /// by the real renderer with room for rows of cover text: the list, the set and the spans.
    fn alerted_block_scene(
        alert: bool,
    ) -> (
        DisplayList,
        TargetSet,
        oa_display::core::traffic::BlockSpans,
    ) {
        use oa_display::core::traffic::{
            build_traffic_marked, AlertState, BlockAlertMark, BlockMarks,
        };
        let mut set = targets_new(1).expect("one target slot");
        targets_push(&mut set, &block_target(0)).expect("well-formed target");
        let extra = ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 110,
            text_bytes: 110 * 85,
        };
        let caps = caps_add(
            &traffic_caps(1, &DEFAULT_STYLE).expect("traffic caps"),
            &extra,
        )
        .expect("capacity");
        let mut list = list_new(caps).expect("bounded list");
        let mut spans = block_spans_new(1);
        let alerts = [BlockAlertMark {
            address: 0x123456,
            conflict: AlertState::Acknowledged,
            terrain: AlertState::None,
            altitude: AlertState::None,
            route: AlertState::None,
        }];
        build_traffic_marked(
            &mut list,
            &block_projection(),
            &oa_geo::wgs84(),
            &set,
            &DEFAULT_STYLE,
            &mut spans,
            &BlockMarks {
                alerts: if alert { &alerts } else { &[] },
                ..BlockMarks::default()
            },
        )
        .expect("traffic render");
        (list, set, spans)
    }

    // A block is alerted when its first row is a row of alert tags in the alert colour, and not
    // when it has none or when a callsign is all its first row holds.
    // REQ: OA-REG-085
    #[test]
    fn a_block_is_alerted_by_the_alert_tag_row_that_leads_it() {
        use oa_display::core::traffic::is_alert_tag_line;
        for line in ["CA", "LA", "ALT", "RTE", "CA LA", "CA LA ALT RTE", "RTE CA"] {
            assert!(is_alert_tag_line(line), "{line}");
        }
        for line in [
            "", "C", "CAA", "CA  LA", " CA", "CA ", "ca", "UAL1", "CA UAL1", "LQ",
        ] {
            assert!(!is_alert_tag_line(line), "{line:?}");
        }
        for (alert, rows) in [(true, 5), (false, 4)] {
            let (list, set, spans) = alerted_block_scene(alert);
            let groups = collect_block_groups(
                &list,
                &block_projection(),
                &targets_columns(&set),
                &[],
                &spans,
            )
            .expect("groups");
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].end - groups[0].start, rows);
            assert_eq!(block_alerted(&list, &groups[0]), alert);
            // The sample has no ownership entry, so its callsign row ends in the unknown-owner mark.
            assert_eq!(text_at(&list, 0), if alert { "CA" } else { "UAL1*" });
        }
        // The alert colour is part of it: the same text in another colour is a callsign.
        let (mut list, set, spans) = alerted_block_scene(true);
        let groups = collect_block_groups(
            &list,
            &block_projection(),
            &targets_columns(&set),
            &[],
            &spans,
        )
        .expect("groups");
        list.texts.colour[0] = oa_display::core::palette::TEXT;
        assert!(!block_alerted(&list, &groups[0]));
    }

    // A block with alert tags is not held to the leader cap: with every place in reach taken it
    // goes to the first clear place at any distance, where one without them is not placed.
    // REQ: OA-REG-085
    #[test]
    fn a_block_with_alert_tags_takes_a_place_out_of_reach_where_another_is_not_placed() {
        let projection = block_projection();
        for alert in [true, false] {
            let (list, set, spans) = alerted_block_scene(alert);
            let groups =
                collect_block_groups(&list, &projection, &targets_columns(&set), &[], &spans)
                    .expect("groups");
            let group = &groups[0];
            let (w, h) = (
                group.original.x1 - group.original.x0,
                group.original.y1 - group.original.y0,
            );
            let taken = every_place_in_reach(group.center, w, h);
            let choice = choose_renderable_block(
                group,
                &list,
                &projection,
                BlockPlacementObstacles {
                    placed: &taken,
                    priority: &[],
                },
                &[],
                &[],
            )
            .expect("choice");
            if alert {
                let BlockChoice::Whole(bounds) = choice else {
                    unreachable!("an alerted block is placed whole")
                };
                assert_eq!(bounds, place_candidate(group.center, w, h, 25));
            } else {
                assert!(matches!(choice, BlockChoice::NotPlaced));
            }
        }
    }

    // A block that has alert tags and cannot be placed leaves the dashed mark on its symbol, as one
    // with a doubt tag does; one with neither leaves none.
    // REQ: OA-REG-085
    #[test]
    fn an_unplaced_block_with_alert_tags_marks_its_symbol() {
        let projection = block_projection();
        for alert in [true, false] {
            let (mut list, set, spans) = alerted_block_scene(alert);
            let cover = cover_scope_with_text(&mut list);
            let columns = targets_columns(&set);
            let mut grid = BlockGrid::new(
                1,
                projection.width,
                projection.height,
                BLOCK_GRID_TEXT_ENTRIES,
            )
            .expect("grid");
            let mut groups = Vec::new();
            let mut counts = BlockCounts::default();
            declutter_blocks(
                &mut list,
                &BlockPass {
                    projection: &projection,
                    targets: &columns,
                    symbol_only: &[],
                    spans: &spans,
                    obstacle_start: Some(cover),
                    keep_out: (0, 0),
                },
                &mut groups,
                &mut counts,
                &mut grid,
            )
            .expect("pass");
            assert_eq!(counts.not_placed, 1, "alert {alert}");
            assert_eq!(
                counts.unplaced_marks,
                if alert {
                    vec![groups[0].center]
                } else {
                    vec![]
                }
            );
            assert!((0..cover).all(|row| text_at(&list, row).is_empty()));
        }
    }

    // The leader line of a block the declutter hid is taken off the frame, so no line leads to
    // nothing, and only that block's line.
    // REQ: OA-REG-085
    #[test]
    fn the_leader_line_of_a_hidden_block_is_parked_off_the_frame() {
        use oa_display::core::list::{list_new, push_line, ListCaps};
        use oa_display::core::traffic::{block_spans_from_rows, LAYER_LEADER};
        let mut list = list_new(ListCaps {
            lines: 4,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        })
        .expect("list");
        for y in [10, 20] {
            push_line(&mut list, (0, y * 16), (50 * 16, y * 16), 1, LAYER_LEADER).expect("line");
        }
        let spans = block_spans_from_rows(&[(7, 1), (9, 1)]);
        let set = oa_display::core::traffic::targets_new(1).expect("set");
        let columns = targets_columns(&set);
        let projection = oa_display::core::project::projection_new(
            410_000_000,
            -870_000_000,
            180.0,
            800,
            600,
            0,
        )
        .expect("view");
        let pass = BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &[],
            spans: &spans,
            obstacle_start: None,
            keep_out: (0, 0),
        };
        // The recorded leader rows: the first block's line is row 1, the second's is row 0.
        let mut rows = LeaderRows {
            rows: vec![(7, 1), (9, 0)],
            made: true,
            ..LeaderRows::default()
        };
        let group = BlockGroup {
            address: 1,
            start: 7,
            end: 8,
            center: (0, 0),
            original: TextBounds {
                x0: 0,
                y0: 0,
                x1: 1,
                y1: 1,
            },
            original_lengths: [0; MAX_BLOCK_LINES],
            taken_by: 0,
        };
        park_leader(&mut list, &mut rows, &pass, &group);
        assert_eq!((list.lines.x0[1], list.lines.y0[1]), PARKED_LINE);
        assert_eq!((list.lines.x1[1], list.lines.y1[1]), PARKED_LINE);
        assert_eq!((list.lines.x0[0], list.lines.y0[0]), (0, 160));
        assert_eq!((list.lines.x1[0], list.lines.y1[0]), (800, 160));
        let other = BlockGroup { start: 99, ..group };
        park_leader(&mut list, &mut rows, &pass, &other);
        assert_eq!((list.lines.x0[0], list.lines.y0[0]), (0, 160));
    }

    // A block the declutter leaves where it was drawn is joined too when its leader line does not
    // end at it (a block of a tag row alone is drawn with its leader ending below the row), and its
    // leader is left alone when it does.
    // REQ: OA-REG-085
    #[test]
    fn a_block_left_in_place_gets_its_leader_line_to_end_at_it() {
        use oa_display::core::list::{list_new, ListCaps};
        use oa_display::core::project::projection_new;
        use oa_display::core::traffic::{
            block_leader, caps_add, targets_new, targets_push, traffic_caps, Target, IDENT_UNKNOWN,
            NO_IDENT, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(1).expect("a target slot");
        targets_push(
            &mut targets,
            &Target {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                alt_ft: 20_000,
                addr: 0x123456,
                ident_age_s: u32::MAX,
                r95_m: f32::NAN,
                trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
                callsign: *b"UAL001\0\0",
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: NO_IDENT,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_UNKNOWN,
            },
        )
        .expect("well-formed target");
        let style = DEFAULT_STYLE;
        let empty = ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 0,
            text_bytes: 0,
        };
        let caps = caps_add(&traffic_caps(1, &style).expect("capacity"), &empty).expect("caps");
        let mut list = list_new(caps).expect("bounded display list");
        let mut spans = oa_display::core::traffic::block_spans_new(1);
        oa_display::core::traffic::build_traffic_spans(
            &mut list,
            &projection,
            &oa_geo::wgs84(),
            &targets,
            &style,
            None,
            &mut spans,
        )
        .expect("traffic render");
        let columns = targets_columns(&targets);
        let pass = BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &[],
            spans: &spans,
            obstacle_start: None,
            keep_out: (0, 0),
        };
        let groups =
            collect_block_groups(&list, &projection, &columns, &[], &spans).expect("group");
        let group = groups[0];
        let bounds = group.original;
        let row = block_leader(&spans, 0).expect("a leader line");
        let end_of = |list: &DisplayList| (list.lines.x1[row], list.lines.y1[row]);
        let mut rows = LeaderRows::default();
        // The drawn leader ends at the block: left as it is.
        let drawn = end_of(&list);
        reattach_leader(&mut list, &mut rows, &pass, &group, (bounds, false));
        assert_eq!(end_of(&list), drawn);
        // The same leader ending 40 px below the block is brought to it.
        list.lines.y1[row] += 40 * 16;
        reattach_leader(&mut list, &mut rows, &pass, &group, (bounds, false));
        let (x, y) = end_of(&list);
        let gap = |p: i32, lo: i32, hi: i32| (lo * 16 - p).max(p - hi * 16).max(0);
        assert_eq!(
            (gap(x, bounds.x0, bounds.x1), gap(y, bounds.y0, bounds.y1)),
            (0, 0)
        );
        // A block that did move is joined even when its leader ends at it already: from 8 px out of
        // the symbol to the block.
        list.lines.x0[row] = 0;
        list.lines.y0[row] = 0;
        reattach_leader(&mut list, &mut rows, &pass, &group, (bounds, true));
        let start = (
            list.lines.x0[row] - group.center.0,
            list.lines.y0[row] - group.center.1,
        );
        let out = oa_math::hypot(f64::from(start.0), f64::from(start.1)) / 16.0;
        assert!((out - 8.0).abs() <= 1.0, "starts {out} px from the symbol");
    }

    /// A list with `lines` leader lines of 50 px at the top, a projection and the spans of one block
    /// whose first text row is 7, for the leader tests; the lines' row is the block's.
    fn leader_scene(
        lines: usize,
    ) -> (
        DisplayList,
        oa_display::core::traffic::BlockSpans,
        Projection,
    ) {
        use oa_display::core::list::{list_new, push_line, ListCaps};
        use oa_display::core::traffic::LAYER_LEADER;
        let mut list = list_new(ListCaps {
            lines: 8,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 8,
            text_bytes: 64,
        })
        .expect("list");
        for _ in 0..lines {
            push_line(&mut list, (0, 160), (800, 160), 1, LAYER_LEADER).expect("line");
        }
        let projection =
            projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 0).expect("view");
        (
            list,
            oa_display::core::traffic::block_spans_from_rows(&[(7, 1)]),
            projection,
        )
    }

    fn leader_group(center: (i32, i32)) -> BlockGroup {
        BlockGroup {
            address: 1,
            start: 7,
            end: 8,
            center,
            original: TextBounds {
                x0: 0,
                y0: 0,
                x1: 1,
                y1: 1,
            },
            original_lengths: [0; MAX_BLOCK_LINES],
            taken_by: 0,
        }
    }

    // A block moved to any side of its symbol gets a leader line that starts 8 px out from the
    // centre on the way to the nearest point of its box and ends exactly there, on the side the
    // box is on: east, west, south and north (the box's high edge when it lies above the symbol).
    // REQ: OA-REG-085
    #[test]
    fn a_moved_block_is_joined_on_each_side_of_its_symbol() {
        let (mut list, spans, projection) = leader_scene(1);
        let set = oa_display::core::traffic::targets_new(1).expect("set");
        let columns = targets_columns(&set);
        let pass = BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &[],
            spans: &spans,
            obstacle_start: None,
            keep_out: (0, 0),
        };
        let centre = (500 * 16, 500 * 16);
        let group = leader_group(centre);
        let boxed = |x0, y0| TextBounds {
            x0,
            y0,
            x1: x0 + 60,
            y1: y0 + 40,
        };
        for (bounds, start, end) in [
            // East, 100 px: nearest point is the box's left edge at the symbol's height.
            (boxed(600, 480), (508, 500), (600, 500)),
            // West: the right edge.
            (boxed(340, 480), (492, 500), (400, 500)),
            // South: the top edge.
            (boxed(470, 600), (500, 508), (500, 600)),
            // North: the bottom edge, the box's high side.
            (boxed(470, 350), (500, 492), (500, 390)),
        ] {
            let mut rows = LeaderRows {
                rows: vec![(7, 0)],
                made: true,
                ..LeaderRows::default()
            };
            reattach_leader(&mut list, &mut rows, &pass, &group, (bounds, true));
            let line = |c: &Vec<i32>| c[0] / 16;
            assert_eq!(
                (
                    (line(&list.lines.x0), line(&list.lines.y0)),
                    (line(&list.lines.x1), line(&list.lines.y1))
                ),
                (start, end),
                "{bounds:?}"
            );
        }
        // A box 8 px from the centre or nearer needs no line length: the line is drawn at the point.
        let mut rows = LeaderRows {
            rows: vec![(7, 0)],
            made: true,
            ..LeaderRows::default()
        };
        reattach_leader(&mut list, &mut rows, &pass, &group, (boxed(508, 480), true));
        assert_eq!(
            (list.lines.x0[0], list.lines.y0[0]),
            (list.lines.x1[0], list.lines.y1[0])
        );
        assert_eq!(list.lines.x1[0], 508 * 16);
        // A box 8.0625 px out has a line of length, from 8 px out: `<=` on the start distance.
        let off = leader_group((500 * 16 - 1, 500 * 16));
        reattach_leader(&mut list, &mut rows, &pass, &off, (boxed(508, 480), true));
        assert_eq!(list.lines.x0[0], 500 * 16 - 1 + 8 * 16);
        assert_eq!(list.lines.x1[0], 508 * 16);
    }

    // A block left where it was drawn keeps its leader line while the line ends within 8 px of the
    // box, whichever side of the box it ends on, and is joined again beyond that.
    // REQ: OA-REG-085
    #[test]
    fn a_block_left_in_place_keeps_a_leader_ending_within_eight_pixels_of_it() {
        let (mut list, spans, projection) = leader_scene(1);
        let set = oa_display::core::traffic::targets_new(1).expect("set");
        let columns = targets_columns(&set);
        let pass = BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &[],
            spans: &spans,
            obstacle_start: None,
            keep_out: (0, 0),
        };
        let group = leader_group((500 * 16, 500 * 16));
        // The box is 100 px east of the symbol: x 600 to 660 and y 480 to 520, in pixels.
        let bounds = TextBounds {
            x0: 600,
            y0: 480,
            x1: 660,
            y1: 520,
        };
        let sides: [(i32, i32, i32, i32); 4] = [
            // Ends west of the box (the low side of x), then east (the high side), above, below.
            (-1, 0, 600, 500),
            (1, 0, 660, 500),
            (0, -1, 630, 480),
            (0, 1, 630, 520),
        ];
        for (dx, dy, edge_x, edge_y) in sides {
            for (extra, kept) in [(128, true), (129, false)] {
                let end = (edge_x * 16 + dx * extra, edge_y * 16 + dy * extra);
                let mut rows = LeaderRows {
                    rows: vec![(7, 0)],
                    made: true,
                    ..LeaderRows::default()
                };
                list.lines.x0[0] = 8100;
                list.lines.y0[0] = 8000;
                list.lines.x1[0] = end.0;
                list.lines.y1[0] = end.1;
                reattach_leader(&mut list, &mut rows, &pass, &group, (bounds, false));
                let unchanged = (list.lines.x1[0], list.lines.y1[0]) == end;
                assert_eq!(unchanged, kept, "{dx},{dy} {extra}");
                if !kept {
                    assert_eq!(
                        (list.lines.x1[0], list.lines.y1[0]),
                        (600 * 16, 500 * 16),
                        "joined to the box"
                    );
                }
            }
        }
    }

    // A leader line drawn for a block that had none is noted for the passes that follow in the
    // frame: the next pass finds it, moves it rather than drawing another, and parks it with the
    // block when that is hidden; the first pass of a frame forgets the last frame's.
    // REQ: OA-REG-085
    #[test]
    fn a_leader_line_drawn_for_an_unled_block_is_found_again_and_parked_with_it() {
        let (mut list, spans, projection) = leader_scene(0);
        let set = oa_display::core::traffic::targets_new(1).expect("set");
        let columns = targets_columns(&set);
        let pass = BlockPass {
            projection: &projection,
            targets: &columns,
            symbol_only: &[],
            spans: &spans,
            obstacle_start: None,
            keep_out: (0, 0),
        };
        for row in 0..2 {
            push_text(&mut list, (0, 0), 10, 0, 3, LAYER_BLOCK, "X").expect("text");
            let _ = row;
        }
        let mut grid = BlockGrid::new(1, 800, 600, BLOCK_GRID_TEXT_ENTRIES).expect("grid");
        let group = BlockGroup {
            start: 0,
            end: 2,
            ..leader_group((500 * 16, 500 * 16))
        };
        let east = TextBounds {
            x0: 600,
            y0: 480,
            x1: 660,
            y1: 520,
        };
        let lines = |list: &DisplayList| list.lines.x0.len();
        // The first pass of the frame draws the line and notes it.
        let mut first = LeaderRows::from_spare(&mut grid, true);
        reattach_leader(&mut list, &mut first, &pass, &group, (east, true));
        assert_eq!((lines(&list), first.pushed.clone()), (1, vec![(0, 0)]));
        assert_eq!(list.lines.x1[0], 600 * 16);
        first.keep(&mut grid);
        // The next pass of the frame finds it there and moves it to the block's new place.
        let mut second = LeaderRows::from_spare(&mut grid, false);
        let west = TextBounds {
            x0: 340,
            y0: 480,
            x1: 400,
            y1: 520,
        };
        reattach_leader(&mut list, &mut second, &pass, &group, (west, true));
        assert_eq!(lines(&list), 1, "moved, not drawn again");
        assert_eq!(list.lines.x1[0], 400 * 16);
        assert_eq!(second.pushed, vec![(0, 0)]);
        // The block is hidden in that pass: its line is parked, though the build never recorded it.
        park_leader(&mut list, &mut second, &pass, &group);
        assert_eq!((list.lines.x0[0], list.lines.y0[0]), PARKED_LINE);
        assert_eq!((list.lines.x1[0], list.lines.y1[0]), PARKED_LINE);
        second.keep(&mut grid);
        // A new frame starts with none.
        let fresh = LeaderRows::from_spare(&mut grid, true);
        assert!(fresh.pushed.is_empty());
        // A block that moves too little for a line is given none.
        let mut near = LeaderRows::default();
        let before = lines(&list);
        reattach_leader(
            &mut list,
            &mut near,
            &pass,
            &BlockGroup { start: 1, ..group },
            (TextBounds { x0: 508, ..east }, true),
        );
        assert_eq!(lines(&list), before);
        assert!(near.pushed.is_empty());
        // And an unmoved block that had none is given none either, however far it is.
        reattach_leader(&mut list, &mut near, &pass, &group, (east, false));
        assert_eq!(lines(&list), before);
    }

    // A block counts as changed when it is in another place, or when it was shortened in the place
    // it was drawn.
    // REQ: OA-REG-085
    #[test]
    fn a_block_is_changed_when_moved_or_shortened() {
        let here = TextBounds {
            x0: 10,
            y0: 10,
            x1: 50,
            y1: 30,
        };
        let there = TextBounds { x0: 11, ..here };
        let reduced = Reduced {
            bounds: here,
            kept: 2,
            altitude_len: 0,
        };
        assert!(!block_changed(&BlockChoice::Whole(here), here, here));
        assert!(block_changed(&BlockChoice::Whole(there), there, here));
        assert!(block_changed(&BlockChoice::Shortened(reduced), here, here));
        assert!(block_changed(&BlockChoice::Shortened(reduced), there, here));
    }

    fn moved_blocks_are_joined_to_their_symbols(
        leader_len: u8,
        leaders_drawn: usize,
        second_lat_offset: i32,
    ) {
        use oa_display::core::list::{list_new, ListCaps};
        use oa_display::core::project::projection_new;
        use oa_display::core::traffic::{
            caps_add, targets_new, targets_push, traffic_caps, Target, IDENT_UNKNOWN, LAYER_LEADER,
            NO_IDENT, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(2).expect("two target slots");
        for (address, latitude, callsign) in [
            (0x123456, 410_000_000, *b"UAL001\0\0"),
            (0x123457, 410_000_000 + second_lat_offset, *b"UAL002\0\0"),
        ] {
            let target = Target {
                lat_e7: latitude,
                lon_e7: -870_000_000,
                alt_ft: 20_000,
                addr: address,
                ident_age_s: u32::MAX,
                r95_m: f32::NAN,
                trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
                callsign,
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: NO_IDENT,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_UNKNOWN,
            };
            targets_push(&mut targets, &target).expect("well-formed target");
        }
        let style = TrafficStyle {
            leader_len,
            ..DEFAULT_STYLE
        };
        let caps = caps_add(
            &traffic_caps(2, &style).expect("traffic list capacity"),
            &ListCaps {
                lines: 0,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 0,
                text_bytes: 0,
            },
        )
        .expect("capacity");
        let mut list = list_new(caps).expect("bounded display list");
        let mut spans = oa_display::core::traffic::block_spans_new(2);
        oa_display::core::traffic::build_traffic_spans(
            &mut list,
            &projection,
            &oa_geo::wgs84(),
            &targets,
            &style,
            None,
            &mut spans,
        )
        .expect("initial traffic render");
        let leader_count = |list: &DisplayList| {
            list.lines
                .layer
                .iter()
                .filter(|&&layer| layer == LAYER_LEADER)
                .count()
        };
        let leaders_before = leader_count(&list);
        assert_eq!(leaders_before, leaders_drawn);

        let mut groups = Vec::new();
        let mut counts = BlockCounts::default();
        let columns = targets_columns(&targets);
        let mut grid = BlockGrid::new(
            2,
            projection.width,
            projection.height,
            BLOCK_GRID_TEXT_ENTRIES,
        )
        .expect("grid");
        declutter_blocks(
            &mut list,
            &BlockPass {
                projection: &projection,
                targets: &columns,
                symbol_only: &[],
                spans: &spans,
                obstacle_start: None,
                keep_out: (0, 0),
            },
            &mut groups,
            &mut counts,
            &mut grid,
        )
        .expect("layout all visible traffic blocks");
        assert_eq!(leader_count(&list), 2, "each block has one leader line now");
        for (group, latitude) in groups
            .iter()
            .zip([410_000_000, 410_000_000 + second_lat_offset])
        {
            let (start, end) = block_group_text_span(group).expect("span");
            let bounds = block_bounds(&list, start, end).expect("bounds");
            let centre = project(&projection, latitude, -870_000_000).expect("projects");
            let joined = (0..list.lines.x0.len()).any(|i| {
                if list.lines.layer[i] != LAYER_LEADER {
                    return false;
                }
                let (x0, y0) = (list.lines.x0[i], list.lines.y0[i]);
                let (x1, y1) = (list.lines.x1[i], list.lines.y1[i]);
                let from =
                    oa_math::hypot(f64::from(x0 - centre.0), f64::from(y0 - centre.1)) / 16.0;
                let gap = |p: i32, lo: i32, hi: i32| (lo * 16 - p).max(p - hi * 16).max(0);
                let to = oa_math::hypot(
                    f64::from(gap(x1, bounds.x0, bounds.x1)),
                    f64::from(gap(y1, bounds.y0, bounds.y1)),
                ) / 16.0;
                from <= 8.5 && to <= 1.0
            });
            assert!(
                joined,
                "a leader line joins the symbol to its block {bounds:?}"
            );
        }
    }

    // The scope's callsign table follows the callsign each track last reported: set with the
    // evidence, dropped with it (the report without a callsign, a conflicting one, the track gone
    // or its evidence older than its newest report), so a callsign the address stopped sending does
    // not stay on the block and the block shows the address again.
    // REQ: OA-REG-085
    #[test]
    fn the_scope_callsigns_follow_what_each_track_last_reported() {
        use oa_scope_replay::rows::callsign_at;
        let mut s = new_surveillance();
        let track = |address: u32, newest_source_ns: i64| ObservedTrack {
            state_ns: 0,
            newest_source_ns,
            address,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft: 0,
            vertical_rate_fpm: 0,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        };
        let held = |callsign: &[u8; 8], source_ns| TrackCallsignEvidence {
            callsign: *callsign,
            source_ns,
        };
        let at = |s: &Surveillance, address| callsign_at(&s.scope_callsigns, address, 100);
        track_callsign_set(&mut s, 1, held(b"UAL123\0\0", 50));
        track_callsign_set(&mut s, 2, held(b"DAL9\0\0\0\0", 40));
        assert_eq!(at(&s, 1).callsign, *b"UAL123\0\0");
        assert!(!at(&s, 1).conflict);
        assert_eq!(at(&s, 3).callsign, [0; 8]);
        // A new callsign replaces the old one, and a report without one removes it.
        track_callsign_set(&mut s, 1, held(b"UAL456\0\0", 55));
        assert_eq!(at(&s, 1).callsign, *b"UAL456\0\0");
        // The same callsign again takes the newer time and leaves the table as it was.
        track_callsign_set(&mut s, 1, held(b"UAL456\0\0", 57));
        assert_eq!(at(&s, 1).callsign, *b"UAL456\0\0");
        assert_eq!(s.track_callsigns.get(&1).map(|e| e.source_ns), Some(57));
        assert_eq!(at(&s, 2).callsign, *b"DAL9\0\0\0\0");
        // Dropping an address that holds none changes nothing.
        track_callsign_drop(&mut s, 9);
        assert_eq!(at(&s, 2).callsign, *b"DAL9\0\0\0\0");
        assert_eq!(at(&s, 9).callsign, [0; 8]);
        track_callsign_drop(&mut s, 1);
        assert_eq!(at(&s, 1).callsign, [0; 8]);
        assert!(!s.track_callsigns.contains_key(&1));
        // Pruning drops the evidence older than the track's newest report, and the track that left.
        s.tracker_drop_after_ns = 1_000;
        track_callsign_set(&mut s, 1, held(b"UAL456\0\0", 55));
        prune_track_callsigns(&mut s, &[track(1, 55), track(2, 60)], 60);
        assert_eq!(at(&s, 1).callsign, *b"UAL456\0\0");
        assert_eq!(at(&s, 2).callsign, [0; 8]);
        assert!(!s.track_callsigns.contains_key(&2));
        prune_track_callsigns(&mut s, &[track(2, 60)], 60);
        assert_eq!(at(&s, 1).callsign, [0; 8]);
        assert!(s.track_callsigns.is_empty());
    }

    /// The centred `CA <A>/<B>` labels on the connectors (the list rows are right aligned).
    fn ca_overlay_labels(s: &Surveillance) -> usize {
        let list = &s.scope.list;
        (0..list.texts.x.len())
            .filter(|&index| {
                let (Some(start), Some(len), Some(align)) = (
                    list.texts.start.get(index),
                    list.texts.len.get(index),
                    list.texts.align.get(index),
                ) else {
                    return false;
                };
                let (Ok(start), Ok(len)) = (usize::try_from(*start), usize::try_from(*len)) else {
                    return false;
                };
                *align == oa_display::core::list::ALIGN_CENTRE
                    && list
                        .text
                        .get(start..start + len)
                        .is_some_and(|text| text == "CA")
            })
            .count()
    }

    fn ca_overlay_connectors(s: &Surveillance) -> usize {
        s.scope
            .list
            .lines
            .layer
            .iter()
            .zip(&s.scope.list.lines.colour)
            .filter(|(layer, colour)| {
                **layer == CA_CONNECTOR_LAYER && **colour == oa_display::core::palette::ALERT
            })
            .count()
    }

    // Mutation killed: size every multi-line traffic block from only its first text row.
    // REQ: OA-REG-019
    #[test]
    fn traffic_block_bounds_union_actual_renderer_rows() {
        use oa_display::core::list::{list_new, push_text, ListCaps};

        let mut list = list_new(ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 2,
            text_bytes: 6,
        })
        .expect("two-row block list");
        let anchors = [(100 * 16, 100 * 16), (105 * 16, 114 * 16)];
        let sizes = [8, 10];
        for (anchor, size) in anchors.into_iter().zip(sizes) {
            push_text(
                &mut list,
                anchor,
                size,
                0,
                oa_display::core::palette::TEXT,
                LAYER_BLOCK,
                "001",
            )
            .expect("synthetic traffic row");
        }

        let row_bounds = (0..2)
            .map(|row| {
                let text = text_at(&list, row);
                font::text_block_bounds_px(
                    (
                        *list.texts.x.get(row).expect("row x"),
                        *list.texts.y.get(row).expect("row y"),
                    ),
                    *list.texts.size.get(row).expect("row size"),
                    *list.texts.align.get(row).expect("row alignment"),
                    text.chars().count(),
                    1,
                    u32::from(*list.texts.size.get(row).expect("row size")) + 2,
                )
            })
            .collect::<Vec<_>>();
        let expected = TextBounds {
            x0: row_bounds
                .iter()
                .map(|bounds| bounds.x0)
                .min()
                .expect("rows exist"),
            y0: row_bounds
                .iter()
                .map(|bounds| bounds.y0)
                .min()
                .expect("rows exist"),
            x1: row_bounds
                .iter()
                .map(|bounds| bounds.x1)
                .max()
                .expect("rows exist"),
            y1: row_bounds
                .iter()
                .map(|bounds| bounds.y1)
                .max()
                .expect("rows exist"),
        };
        assert_eq!(
            block_bounds(&list, 0, 2).expect("measured traffic block"),
            expected
        );
    }

    // REQ: OA-SAF-021, OA-SAF-023, OA-CA-035
    #[test]
    fn visible_scan_frame_filters_only_the_suppressed_alert_at_the_presenter() {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin visible scan frame");
        for address in [0x123456, 0x123457, 0x123458, 0x123459] {
            let mut event = position(SECOND_NS, SECOND_NS, address, 1);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("first normal scan input is admitted");
        }
        let first = surveillance_finish(&mut s, None).expect("first visible frame is produced");
        assert!(!first.surveillance_withheld);

        surveillance_begin(&mut s, 2 * SECOND_NS).expect("begin confirming scan frame");
        let mut policy = oa_safety::inhibit::inhibit_config_none();
        policy.max_alert_suppression_ns = Some(5 * SECOND_NS);
        oa_safety::inhibit::pair_suppress_create(
            &mut s.inhibits,
            &policy,
            &oa_safety::inhibit::PairSuppressRequest {
                addr_a: 0x123456,
                addr_b: 0x123457,
                alert_start_ns: 2 * SECOND_NS,
                start_ns: 2 * SECOND_NS,
                end_ns: 5 * SECOND_NS,
                text: oa_safety::inhibit::AlertControlText {
                    reason: "SECTOR COORDINATION",
                    author: "SUP A",
                },
            },
            2 * SECOND_NS,
        )
        .expect("pair control is admitted before the scan");
        for address in [0x123456, 0x123457, 0x123458, 0x123459] {
            let mut event = position(2 * SECOND_NS, 2 * SECOND_NS, address, 2);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("confirming scan input is admitted");
        }

        let frame = surveillance_finish(&mut s, None).expect("visible frame is produced");
        assert!(!frame.surveillance_withheld);
        let overlay = frame
            .ca_overlay
            .expect("rendered frame reports CA overlays");
        assert_eq!(overlay.pairs_examined as usize, frame.ca_open.len());
        assert_eq!(overlay.pairs_drawn as usize, frame.ca_open.len());
        assert_eq!(overlay.pairs_offscreen, 0);
        assert_eq!(overlay.pairs_unlocated, 0);
        assert_eq!(ca_overlay_connectors(&s), frame.ca_open.len());
        assert_eq!(ca_overlay_labels(&s), frame.ca_open.len());
        let alert_colour = oa_display::core::palette::bytes_of(oa_display::core::palette::ALERT)
            .expect("alert palette entry exists");
        assert!(s
            .scope
            .buf
            .chunks_exact(4)
            .any(|pixel| pixel == alert_colour.as_slice()));
        assert!(frame
            .ca_open
            .iter()
            .any(|alert| (alert.addr_a, alert.addr_b) == (0x123458, 0x123459)));
        assert!(frame.ca_open.iter().all(|alert| {
            (alert.addr_a, alert.addr_b) != (0x123456, 0x123457)
                && alert.flags & oa_ca::AF_SUPPRESSED == 0
        }));
        assert!(frame.ca_suppressed.iter().any(|receipt| {
            (receipt.addr_a, receipt.addr_b, receipt.alert_start_ns)
                == (0x123456, 0x123457, 2 * SECOND_NS)
        }));
        assert!(frame.tracks.iter().any(|track| track.address == 0x123456));
        assert!(frame.tracks.iter().any(|track| track.address == 0x123457));
        assert!(frame.displayed > 0);
        let target_colour = oa_display::core::palette::bytes_of(oa_display::core::palette::TARGET)
            .expect("target palette entry exists");
        assert!(s
            .scope
            .buf
            .chunks_exact(4)
            .any(|pixel| pixel == target_colour.as_slice()));

        let suppressed_start = ca_open(&s.ca)
            .iter()
            .find(|alert| (alert.addr_a, alert.addr_b) == (0x123456, 0x123457))
            .map(|alert| alert.start_ns)
            .expect("suppression retains the current CA episode");
        surveillance_begin(&mut s, 5 * SECOND_NS).expect("begin post-expiry scan");
        for address in [0x123456, 0x123457, 0x123458, 0x123459] {
            let mut event = position(5 * SECOND_NS, 5 * SECOND_NS, address, 3);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("post-expiry position is admitted");
        }
        let revealed = surveillance_finish(&mut s, None).expect("expired alert is presented");
        let reopened = revealed
            .ca_open
            .iter()
            .find(|alert| (alert.addr_a, alert.addr_b) == (0x123456, 0x123457))
            .expect("the pair connector returns after control expiry");
        assert_eq!(reopened.start_ns, suppressed_start);
        assert_eq!(reopened.flags & oa_ca::AF_SUPPRESSED, 0);
        let overlay = revealed
            .ca_overlay
            .expect("post-expiry raster reports CA overlay");
        assert_eq!(overlay.pairs_drawn as usize, revealed.ca_open.len());
        assert_eq!(ca_overlay_connectors(&s), revealed.ca_open.len());
        assert_eq!(ca_overlay_labels(&s), revealed.ca_open.len());
    }

    // REQ: OA-CA-035
    #[test]
    fn ca_pair_overlay_counts_unlocated_offscreen_and_clipped_current_pairs() {
        let mut s = new_surveillance();
        let mut current_tracks = Vec::new();
        for time in [SECOND_NS, 2 * SECOND_NS] {
            surveillance_begin(&mut s, time).expect("begin normal pair scan");
            for address in [0x123456, 0x123457] {
                let mut event = position(time, time, address, u64::try_from(time).unwrap());
                event.identity.flight_gufi = u128::from(address);
                surveillance_event(&mut s, &event).expect("normal position is admitted");
            }
            let frame = surveillance_finish(&mut s, None).expect("normal pair frame is rendered");
            if time == 2 * SECOND_NS {
                assert!(!frame.ca_open.is_empty());
                current_tracks = frame.tracks;
            }
        }
        let alert = ca_open(&s.ca)
            .first()
            .copied()
            .expect("the current tracker pair raises CA");

        oa_display::list::list_clear(&mut s.scope.list);
        let unlocated = render_ca_overlay(
            &mut s.scope.list,
            &s.scope.view.proj,
            std::slice::from_ref(&alert),
            &[],
            &mut Vec::new(),
        )
        .expect("a missing current track is counted");
        assert_eq!(unlocated.pairs_unlocated, 1);
        assert_eq!(unlocated.pairs_drawn, 0);

        let mut endpoints: Vec<_> = current_tracks
            .iter()
            .copied()
            .filter(|track| track.address == alert.addr_a || track.address == alert.addr_b)
            .collect();
        assert_eq!(endpoints.len(), 2);
        for track in &mut endpoints {
            track.lon_e7 = -700_000_000;
        }
        oa_display::list::list_clear(&mut s.scope.list);
        let offscreen = render_ca_overlay(
            &mut s.scope.list,
            &s.scope.view.proj,
            std::slice::from_ref(&alert),
            &endpoints,
            &mut Vec::new(),
        )
        .expect("two projected endpoints outside the view are counted");
        assert_eq!(offscreen.pairs_offscreen, 1);
        assert_eq!(offscreen.pairs_drawn, 0);

        endpoints[1].lon_e7 = -1_040_000_000;
        oa_display::list::list_clear(&mut s.scope.list);
        let clipped = render_ca_overlay(
            &mut s.scope.list,
            &s.scope.view.proj,
            std::slice::from_ref(&alert),
            &endpoints,
            &mut Vec::new(),
        )
        .expect("a connector crossing the frame remains drawable");
        assert_eq!(clipped.pairs_drawn, 1);
        oa_scope_replay::frame::replay_raster(&mut s.scope)
            .expect("the clipped connector reaches the raster");
        let alert_colour = oa_display::core::palette::bytes_of(oa_display::core::palette::ALERT)
            .expect("alert palette entry exists");
        assert!(s
            .scope
            .buf
            .chunks_exact(4)
            .any(|pixel| pixel == alert_colour.as_slice()));
    }

    fn assert_caption_glyph_outside_warning(
        session: &Surveillance,
        caption: TextBounds,
        warning: TextBounds,
    ) {
        let alert_colour = oa_display::core::palette::bytes_of(oa_display::core::palette::ALERT)
            .expect("alert palette entry exists");
        let stride = usize::try_from(session.scope.spec.stride).expect("scope stride fits");
        let visible = (caption.y0..caption.y1).any(|y| {
            (caption.x0..caption.x1).any(|x| {
                if x >= warning.x0 && x < warning.x1 && y >= warning.y0 && y < warning.y1 {
                    return false;
                }
                let offset = usize::try_from(y).expect("caption y is nonnegative") * stride
                    + usize::try_from(x).expect("caption x is nonnegative") * 4;
                session.scope.buf.get(offset..offset + 4) == Some(alert_colour.as_slice())
            })
        });
        assert!(
            visible,
            "caption glyphs remain visible outside warning overlap"
        );
    }

    // Mutation killed: treating an inhibition caption as ordinary map text lets a later alert
    // overlay blank the safety label during map-label yielding.
    // REQ: OA-DSP-078
    #[test]
    fn inhibition_caption_survives_overlapping_priority_overlay() {
        use oa_display::core::alert_markers::{append_alert_markers, AlertMarker, MarkerState};
        use oa_display::core::list::push_text;
        use oa_display::core::scene::{LAYER_ARTCC_HIGH, LAYER_TEXT};
        use oa_safety::geom::Vertex;
        use oa_safety::inhibit::{inhibit_config_none, inhibit_create, InhibitRequest};
        use oa_safety::net::NetId;

        let mut session = new_surveillance();
        let mut policy = inhibit_config_none();
        policy.max_duration_ns[NetId::ConflictAlert as usize] = Some(200 * SECOND_NS);
        policy.max_start_ahead_ns = Some(0);
        policy.max_extent_e7 = Some(2_000_000);
        let vertices: [Vertex; 4] = [
            (410_000_000, -870_000_000),
            (411_000_000, -870_000_000),
            (411_000_000, -869_000_000),
            (410_000_000, -869_000_000),
        ];
        inhibit_create(
            &mut session.inhibits,
            &policy,
            &InhibitRequest {
                net: NetId::ConflictAlert,
                vertices: &vertices,
                alt_low_ft: 0,
                alt_high_ft: 60_000,
                start_ns: SECOND_NS,
                end_ns: 100 * SECOND_NS,
                reason: "COORDINATION",
                author: "SUP A",
            },
            SECOND_NS,
        )
        .expect("test inhibition is valid");
        surveillance_begin(&mut session, SECOND_NS).expect("begin active-inhibition frame");
        surveillance_finish(&mut session, None).expect("render active-inhibition frame");

        let caption_row = session
            .scope
            .list
            .texts
            .layer
            .iter()
            .position(|&layer| layer == oa_display::core::safety::LAYER_INHIBITION_CAPTION)
            .expect("real surveillance presenter retains the protected caption");
        let caption = text_at(&session.scope.list, caption_row).to_owned();
        assert!(caption.contains("COORDINATION"));
        let caption_bounds = text_row_bounds(&session.scope.list, caption_row)
            .expect("caption has measured text bounds");
        let alert_x16 = ((caption_bounds.x0 + caption_bounds.x1) / 2)
            .checked_mul(16)
            .expect("alert x is representable");
        let alert_label_y_px = (caption_bounds.y0 + caption_bounds.y1) / 2;
        let alert_point_y16 = alert_label_y_px
            .checked_add(5)
            .and_then(|value| value.checked_mul(16))
            .expect("alert y is representable");
        let (alert_lat_e7, alert_lon_e7) = oa_display::core::project::unproject(
            &session.scope.view.proj,
            alert_x16,
            alert_point_y16,
        )
        .expect("warning position remains inside the view");
        let alert_label_y16 = alert_point_y16 - 5 * 16;
        let map_size = *session
            .scope
            .list
            .texts
            .size
            .get(caption_row)
            .expect("caption size exists");
        push_text(
            &mut session.scope.list,
            (alert_x16, alert_label_y16),
            map_size,
            1,
            oa_display::palette::ALERT,
            LAYER_ARTCC_HIGH,
            "FIX",
        )
        .expect("overlapping map label is appended");
        let map_row = session.scope.list.texts.layer.len() - 1;
        let appended_start = session.scope.list.texts.x.len();
        append_alert_markers(
            &mut session.scope.list,
            &session.scope.view.proj,
            &[AlertMarker {
                address: SPARSE_TEST_ADDRESS,
                lat_e7: alert_lat_e7,
                lon_e7: alert_lon_e7,
                state: MarkerState::Warning,
                position_known: 1,
                reserved: [0; 2],
            }],
        )
        .expect("actual alert presenter appends a warning label");
        let warning_row = (appended_start..session.scope.list.texts.layer.len())
            .find(|&row| text_at(&session.scope.list, row) == "W")
            .expect("warning label is in the late alert output");
        let warning_bounds = text_row_bounds(&session.scope.list, warning_row)
            .expect("warning has measured text bounds");
        assert!(
            overlap_area(caption_bounds, warning_bounds) > 0,
            "warning {:?} intersects caption {:?}",
            warning_bounds,
            caption_bounds
        );

        let yielded = yield_map_labels_unpooled(&mut session.scope.list, appended_start)
            .expect("late alert composition yields ordinary map text");
        assert!(yielded > 0, "the overlapping map label yields");
        assert!(
            text_at(&session.scope.list, map_row).is_empty(),
            "ordinary map label yields"
        );
        assert_eq!(text_at(&session.scope.list, caption_row), caption);
        let caption_layer = *session
            .scope
            .list
            .texts
            .layer
            .get(caption_row)
            .expect("caption layer remains present");
        assert_eq!(
            caption_layer,
            oa_display::core::safety::LAYER_INHIBITION_CAPTION
        );
        assert!(map_text_layer(LAYER_TEXT));
        assert!(!map_text_layer(caption_layer));
        oa_scope_replay::frame::replay_raster(&mut session.scope)
            .expect("composed alert and caption reach the raster");

        assert_caption_glyph_outside_warning(&session, caption_bounds, warning_bounds);
    }
    /// A level, stationary track at `lat_deg` on the 88 W meridian, 10,000 ft, no radius.
    fn still_track(addr: u32, lat_deg: f64) -> oa_ca::CaTrack {
        oa_ca::CaTrack {
            lat_deg,
            lon_deg: -88.0,
            addr,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 10_000.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: AIRBORNE,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
        }
    }

    /// Conflict alerts open after one cycle on the pair `lat_deg` and `lat_deg + dlat_deg`, both
    /// level at the same altitude. At 41.5 N one degree of latitude is about 111,000 m.
    fn open_after_one_cycle(s: &mut Surveillance, lat_deg: f64, dlat_deg: f64) -> usize {
        let rows = [
            still_track(0x100001, lat_deg),
            still_track(0x100002, lat_deg + dlat_deg),
        ];
        ca_cycle(
            &mut s.ca,
            SECOND_NS,
            &rows,
            &mut s.alerts,
            &mut s.events,
            &mut s.states,
        );
        ca_open(&s.ca).len()
    }

    fn preset_surveillance(bytes: &[u8]) -> (Surveillance, CaPreset) {
        let preset = oa_ca::ca_preset_parse(bytes, "ZAU").expect("test preset parses");
        let s = surveillance_new_with_profile_and_ca(
            test_model(),
            test_config(100.0),
            DEFAULT_SURVEILLANCE_PROFILE,
            Some((&preset, oa_sha256::sha256(bytes))),
        )
        .expect("surveillance on a preset");
        (s, preset)
    }

    // REQ: OA-CA-036
    #[test]
    fn preset_session_runs_conflict_alert_on_the_preset_volumes_not_the_development_ones() {
        // Preset: default volume the whole globe, 5556 m (3 NM) and 1000 ft; one ordered volume,
        // the box 41..42 N, 89..87 W, with 926 m and 200 ft (the plausibility floors).
        let bytes = b"OACA-PRESET-1\nfacility=ZAU\ndefault=box,-900000000,900000000,-1800000000,1800000000,-2000,60000,5556,1000\nmax_alert_suppression_ns=none\nallow_military_group_suppression=false\nvolume=box,410000000,420000000,-890000000,-870000000,-2000,60000,926,200\n";
        let (preset, preset_sha) = {
            let (s, p) = preset_surveillance(bytes);
            (p, s.ca_run.preset_sha256)
        };
        // The configuration the session builds carries the preset's volumes exactly.
        let config = regional_ca_config(DEFAULT_SURVEILLANCE_PROFILE, Some(&preset));
        assert_eq!(config.default_volume, preset.default_volume);
        assert_eq!(config.n_volumes, 1);
        assert_eq!(config.volumes[0], preset.volumes[0]);
        assert_eq!(config.default_volume.h_m, 5556.0);
        assert_eq!(config.volumes[0].h_m, 926.0);
        assert_eq!(preset_sha, Some(oa_sha256::sha256(bytes)));
        // The development configuration has no ordered volume and the 1300 m / 300 ft default.
        let dev = regional_ca_config(DEFAULT_SURVEILLANCE_PROFILE, None);
        assert_eq!((dev.n_volumes, dev.default_volume.h_m), (0, 1300.0));

        // Pair outside the box (45 N), 0.027 deg of latitude apart = about 3000 m, level:
        // development 1300 m does not alert (3000 > 1300); the preset default 5556 m does
        // (3000 < 5556).
        let mut dev_session = new_surveillance();
        assert_eq!(open_after_one_cycle(&mut dev_session, 45.0, 0.027), 0);
        let (mut preset_session, _) = preset_surveillance(bytes);
        assert_eq!(open_after_one_cycle(&mut preset_session, 45.0, 0.027), 1);

        // Pair inside the box (41.5 N), 0.0099 deg = about 1100 m apart, level: development
        // 1300 m alerts (1100 < 1300); the ordered volume's 926 m does not (1100 > 926).
        let mut dev_session = new_surveillance();
        assert_eq!(open_after_one_cycle(&mut dev_session, 41.5, 0.0099), 1);
        let (mut preset_session, _) = preset_surveillance(bytes);
        assert_eq!(open_after_one_cycle(&mut preset_session, 41.5, 0.0099), 0);
    }

    // REQ: OA-CA-036
    #[test]
    fn run_settings_report_the_values_conflict_alert_ran_with_and_their_source() {
        let bytes = crate::runtime::test_ca_preset_bytes(5556, 1000);
        let (preset_session, _) = preset_surveillance(&bytes);
        assert_eq!(
            surveillance_ca_run_settings(&preset_session),
            CaRunSettings {
                source: CaSource::Preset,
                default_h_m: 5556.0,
                default_v_ft: 1000.0,
                look_ahead_ns: 120_000_000_000,
                preset_sha256: Some(oa_sha256::sha256(&bytes)),
            }
        );
        assert_eq!(
            surveillance_ca_run_settings(&new_surveillance()),
            CaRunSettings {
                source: CaSource::Development,
                default_h_m: 1300.0,
                default_v_ft: 300.0,
                look_ahead_ns: 120_000_000_000,
                preset_sha256: None,
            }
        );
    }

    fn ca_state(s: &Surveillance, now_ns: i64) -> oa_safety::net::NetState {
        oa_safety::net::net_status(&s.states, &s.inhibits, NetId::ConflictAlert, now_ns).state
    }

    // REQ: OA-CA-011, OA-SAF-003
    #[test]
    fn development_settings_degrade_a_running_conflict_alert_net_and_a_real_fault_wins() {
        let degraded = oa_safety::net::NetState::Degraded {
            reason: Reason::DevelopmentParameters,
            area: oa_safety::net::Area::Whole,
            count: 0,
        };
        let far_pair = |s: &mut Surveillance, t_ns: i64| {
            // 45 N and 46 N: a degree (about 111,000 m) apart, far outside every volume.
            let rows = [still_track(0x100001, 45.0), still_track(0x100002, 46.0)];
            let out = oa_ca::ca_cycle_with_inhibits(
                &mut s.ca,
                t_ns,
                &rows,
                &mut s.alerts,
                &mut s.events,
                &mut s.states,
                &mut s.inhibits,
            );
            (
                out.report,
                degrade_for_development_settings(s, t_ns, out.report),
            )
        };

        // A development session whose cycle ran clean reports the new reason, whole area, no count.
        let mut dev = new_surveillance();
        assert_eq!(dev.ca_run.source, CaSource::Development);
        let (report, result) = far_pair(&mut dev, SECOND_NS);
        assert_eq!(report, NetReport::Running);
        assert_eq!(result, Ok(()));
        assert_eq!(ca_state(&dev, SECOND_NS), degraded);

        // The same cycle on a preset session stays running.
        let (mut issued, _) = preset_surveillance(&crate::runtime::test_ca_preset_bytes(1300, 300));
        let (report, result) = far_pair(&mut issued, SECOND_NS);
        assert_eq!((report, result), (NetReport::Running, Ok(())));
        assert_eq!(
            ca_state(&issued, SECOND_NS),
            oa_safety::net::NetState::Running
        );

        // A genuine unavailable wins: a cycle dated at the previous cycle's time is out of order
        // and publishes Unavailable(SurveillanceLost); the degrade must not replace it.
        let (report, result) = far_pair(&mut dev, SECOND_NS);
        assert_eq!(
            report,
            NetReport::Unavailable {
                reason: Reason::SurveillanceLost
            }
        );
        assert_eq!(result, Ok(()));
        assert_eq!(
            ca_state(&dev, SECOND_NS),
            oa_safety::net::NetState::Unavailable {
                reason: Reason::SurveillanceLost
            }
        );

        // A degraded report for a real reason also wins (equal severity: the cycle's reason
        // stays). One row with a non-finite latitude is one unusable input row, so the cycle
        // reports Degraded(InputMissing, whole, count 1).
        let mut dev = new_surveillance();
        let rows = [still_track(0x100001, f64::NAN), still_track(0x100002, 46.0)];
        let out = oa_ca::ca_cycle_with_inhibits(
            &mut dev.ca,
            SECOND_NS,
            &rows,
            &mut dev.alerts,
            &mut dev.events,
            &mut dev.states,
            &mut dev.inhibits,
        );
        let real = NetReport::Degraded {
            reason: Reason::InputMissing,
            area: oa_safety::net::Area::Whole,
            count: 1,
        };
        assert_eq!(out.report, real);
        assert_eq!(
            degrade_for_development_settings(&mut dev, SECOND_NS, out.report),
            Ok(())
        );
        assert_eq!(
            ca_state(&dev, SECOND_NS),
            oa_safety::net::NetState::Degraded {
                reason: Reason::InputMissing,
                area: oa_safety::net::Area::Whole,
                count: 1,
            }
        );
    }

    /// One address, one report per frame at 1 s, 2 s, ... carrying `codes[k]` in frame `k`; the
    /// block detail is `detail`. Returns the last frame and the session.
    fn squawk_frames(
        codes: &[Option<u16>],
        detail: oa_display::core::traffic::TrafficBlockDetail,
    ) -> Result<(SurveillanceFrame, Surveillance), String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = new_surveillance();
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail,
                flight_callsign: matches!(detail, TrafficBlockDetail::Full)
                    .then_some(*b"UAL1\0\0\0\0"),
                ground: TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        let altitude = (detail != TrafficBlockDetail::SymbolOnly).then_some(20_000);
        let mut latest = None;
        for (k, code) in codes.iter().enumerate() {
            let time = (k as i64 + 1) * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let mut event =
                position_with(time, 0x123456, k as u64 + 1, -870_000_000, 10_000, altitude);
            if let EventKind::Position { squawk, .. } = &mut event.kind {
                *squawk = *code;
            }
            surveillance_event(&mut s, &event)?;
            latest = Some(surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?);
        }
        Ok((latest.ok_or("no frame")?, s))
    }

    fn rendered_texts(s: &Surveillance) -> Vec<String> {
        surveillance_text_rows(s)
            .expect("text rows")
            .into_iter()
            .map(|row| row.text)
            .collect()
    }

    // Derivation: the three emergency codes are octal 7500, 7600 and 7700 (HIJK, RDOF, EMRG). A
    // single track is confirmed after three reports 1 s apart, so the third frame shows it; the
    // word is drawn at every block detail, and the stats count one emergency track.
    // REQ: OA-REG-025, OA-DSP-084
    #[test]
    fn an_emergency_squawk_reaches_the_scope_at_every_block_detail() -> Result<(), String> {
        use oa_display::core::traffic::TrafficBlockDetail::{AltitudeOnly, Full, SymbolOnly};
        for (code, word) in [(0o7500, "HIJK"), (0o7600, "RDOF"), (0o7700, "EMRG")] {
            for detail in [Full, AltitudeOnly, SymbolOnly] {
                let (frame, s) = squawk_frames(&[Some(code); 3], detail)?;
                let texts = rendered_texts(&s);
                assert_eq!(texts.iter().filter(|t| t.as_str() == word).count(), 1);
                let stats = frame.traffic_stats.ok_or("no traffic stats")?;
                assert_eq!(stats.emergency_tracks, 1, "{word} {detail:?}");
                assert_eq!(
                    texts.iter().any(|t| t.starts_with("MODE A ")),
                    detail == Full,
                    "{word} {detail:?}: the Mode A line is the Full block's existing field"
                );
            }
        }
        Ok(())
    }

    // Derivation: 1200 is an ordinary code (one step either side of the emergency ones are 7501 and
    // 7477 and are tested in oa-display): the Full block shows it on its Mode A line, with its
    // age 0 s, and nothing else changes; no code at all shows no Mode A line and no word.
    // REQ: OA-REG-025, OA-DSP-084
    #[test]
    fn an_ordinary_squawk_shows_only_on_the_full_block_and_no_squawk_shows_nothing(
    ) -> Result<(), String> {
        use oa_display::core::traffic::TrafficBlockDetail::{AltitudeOnly, Full};
        let (frame, s) = squawk_frames(&[Some(0o1200); 3], Full)?;
        let texts = rendered_texts(&s);
        assert!(texts.iter().any(|t| t == "MODE A 1200 AGE 0s"));
        assert!(!texts
            .iter()
            .any(|t| ["HIJK", "RDOF", "EMRG"].contains(&t.as_str())));
        assert_eq!(frame.traffic_stats.ok_or("stats")?.emergency_tracks, 0);
        let (_, s) = squawk_frames(&[Some(0o1200); 3], AltitudeOnly)?;
        assert!(!rendered_texts(&s).iter().any(|t| t.starts_with("MODE A")));
        // Never a 0000 placeholder: with no code ever seen there is no Mode A line at all.
        let (frame, s) = squawk_frames(&[None; 3], Full)?;
        assert!(!rendered_texts(&s).iter().any(|t| t.starts_with("MODE A")));
        assert_eq!(frame.traffic_stats.ok_or("stats")?.emergency_tracks, 0);
        Ok(())
    }

    // Derivation: reports at 1 s, 2 s, 3 s, 4 s. Code 7500 at 1 s, none at 2 s and 3 s: the held
    // code stays, with its own time, so at 3 s it is 2 s old. A report at 4 s with 1200 replaces
    // it: no word, age 0 s.
    // REQ: OA-REG-025, OA-DSP-084
    #[test]
    fn a_held_squawk_survives_reports_without_one_and_a_newer_code_replaces_it(
    ) -> Result<(), String> {
        use oa_display::core::traffic::TrafficBlockDetail::Full;
        let (frame, s) = squawk_frames(&[Some(0o7500), None, None], Full)?;
        let texts = rendered_texts(&s);
        assert!(texts.iter().any(|t| t == "HIJK"));
        assert!(texts.iter().any(|t| t == "MODE A 7500 AGE 2s"));
        assert_eq!(frame.traffic_stats.ok_or("stats")?.emergency_tracks, 1);
        let (frame, s) = squawk_frames(&[Some(0o7500), None, None, Some(0o1200)], Full)?;
        let texts = rendered_texts(&s);
        assert!(!texts.iter().any(|t| t == "HIJK"));
        assert!(texts.iter().any(|t| t == "MODE A 1200 AGE 0s"));
        assert_eq!(frame.traffic_stats.ok_or("stats")?.emergency_tracks, 0);
        Ok(())
    }

    // Derivation: a code is four octal digits, so 0o7777 (4095) is the largest accepted and
    // 0o10000 (4096) is refused as an invalid position report; 0o0000 is a real code, accepted.
    // REQ: OA-REG-025
    #[test]
    fn a_squawk_above_the_largest_octal_code_is_refused_by_the_session() -> Result<(), String> {
        for (code, accepted) in [(0, true), (0o7777, true), (0o7777 + 1, false)] {
            let mut s = new_surveillance();
            surveillance_begin(&mut s, SECOND_NS)?;
            let mut event = position(SECOND_NS, SECOND_NS, 0x123456, 1);
            if let EventKind::Position { squawk, .. } = &mut event.kind {
                *squawk = Some(code);
            }
            assert_eq!(
                surveillance_stage_event(&s, &event).is_ok(),
                accepted,
                "{code:o}"
            );
        }
        Ok(())
    }

    // Derivation: a block that cannot be placed is hidden and counted (NOT PLACED 1), but the
    // emergency word is its own row on its own layer, so it keeps its text and its place at the
    // symbol. Three 200 px rows of `W` cover the whole 800x600 view as priority obstacles, so no
    // candidate for the block is clear.
    // REQ: OA-DSP-084
    #[test]
    fn declutter_never_removes_the_emergency_word_of_a_block_it_cannot_place() {
        use oa_display::core::list::{list_new, push_text};
        use oa_display::core::project::projection_new;
        use oa_display::core::traffic::{
            build_traffic, targets_new, targets_push, traffic_caps, Target, IDENT_OBSERVED,
            MAX_TRAIL, NO_REACQ, NO_U16,
        };
        let projection = projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view");
        let mut targets = targets_new(1).expect("one target slot");
        targets_push(
            &mut targets,
            &Target {
                lat_e7: 410_000_000,
                lon_e7: -870_000_000,
                alt_ft: 20_000,
                addr: 0x123456,
                ident_age_s: 0,
                r95_m: f32::NAN,
                trail: [(0, 0); MAX_TRAIL],
                callsign: *b"UAL1\0\0\0\0",
                track_ddeg: NO_U16,
                gs_dkt: NO_U16,
                reacq_age_s: NO_REACQ,
                meas_age_s: 0,
                ident: 0o7700,
                flags: 0,
                vrate_fpm: 0,
                trail_len: 0,
                ident_state: IDENT_OBSERVED,
            },
        )
        .expect("well-formed emergency target");
        let mut caps = traffic_caps(1, &NO_MARK).expect("caps");
        caps.texts += 3;
        caps.text_bytes += 64;
        let mut list = list_new(caps).expect("list");
        build_traffic(&mut list, &projection, &oa_geo::wgs84(), &targets, &NO_MARK)
            .expect("traffic");
        let emergency_row = (0..list.texts.x.len())
            .find(|&row| list.texts.layer.get(row) == Some(&LAYER_EMERGENCY))
            .expect("the emergency word row");
        assert_eq!(text_at(&list, emergency_row), "EMRG");
        let obstacle_start = list.texts.x.len();
        for k in 0..3 {
            push_text(
                &mut list,
                (0, (k * 200) * 16),
                200,
                0,
                oa_display::core::palette::ALERT,
                oa_display::core::interaction::LAYER_INTERACTION,
                "WWWWWWWWWW",
            )
            .expect("covering obstacle");
        }
        let columns = targets_columns(&targets);
        let mut counts = BlockCounts::default();
        declutter_scope_blocks(
            &mut list,
            &projection,
            &columns,
            &[],
            &mut Vec::new(),
            Some(obstacle_start),
            &mut counts,
        )
        .expect("declutter");
        assert_eq!(counts.not_placed, 1, "the block is counted as not placed");
        assert_eq!(text_at(&list, emergency_row), "EMRG", "the word stays");
        assert!((0..obstacle_start)
            .filter(|&row| list.texts.layer.get(row) == Some(&LAYER_BLOCK))
            .all(|row| text_at(&list, row).is_empty()));
    }

    // REQ: OA-SAF-024
    #[test]
    fn lost_suppressions_stay_on_the_net_when_the_log_is_cleared_each_cycle() {
        use oa_safety::inhibit::{
            inhibit_config_none, inhibit_create, inhibit_suppress, suppressed_clear,
            suppressed_overflow_net, InhibitRequest, SUPPRESSED_CAP,
        };
        use oa_safety::net::{net_status, Area as NetArea, NetState, NETS};
        let mut s = new_surveillance();
        for net in NETS {
            state_report(&mut s.states, net, NetReport::Running, SECOND_NS, SECOND_NS).unwrap();
        }
        let mut config = inhibit_config_none();
        config.max_duration_ns[oa_safety::net::net_index(NetId::Msaw)] = Some(3600 * SECOND_NS);
        config.max_start_ahead_ns = Some(3600 * SECOND_NS);
        config.max_extent_e7 = Some(100_000);
        let (lat, lon) = (420_000_000, -880_000_000);
        let vertices = [
            (lat - 1_000, lon - 1_000),
            (lat + 1_000, lon - 1_000),
            (lat + 1_000, lon + 1_000),
            (lat - 1_000, lon + 1_000),
        ];
        let request = InhibitRequest {
            net: NetId::Msaw,
            vertices: &vertices,
            alt_low_ft: 0,
            alt_high_ft: 60_000,
            start_ns: 0,
            end_ns: 100 * SECOND_NS,
            reason: "LATCH CHECK",
            author: "TEST",
        };
        inhibit_create(&mut s.inhibits, &config, &request, SECOND_NS).unwrap();
        let status = |s: &Surveillance, net| net_status(&s.states, &s.inhibits, net, SECOND_NS);
        let degraded = |count| NetState::Degraded {
            reason: Reason::SuppressionLogFull,
            area: NetArea::Whole,
            count,
        };
        let lose = |s: &mut Surveillance, extra: usize| {
            // The log holds SUPPRESSED_CAP entries; each suppression beyond it is lost. A
            // fresh log (cleared by the cycle) is filled first.
            for _ in 0..SUPPRESSED_CAP + extra {
                inhibit_suppress(
                    &mut s.inhibits,
                    NetId::Msaw,
                    lat,
                    lon,
                    Some(2000),
                    SECOND_NS,
                );
            }
        };
        // Nothing lost: nothing latched, nothing degraded (the inhibition in force reads as such).
        latch_lost_suppressions(&mut s);
        assert_eq!(status(&s, NetId::Msaw).state, NetState::Inhibited);
        // Three lost in one cycle: the table's mark is 3 until the cycle clears the log, and the
        // latch keeps it for the net after that.
        lose(&mut s, 3);
        assert_eq!(suppressed_overflow_net(&s.inhibits, NetId::Msaw), 3);
        latch_lost_suppressions(&mut s);
        suppressed_clear(&mut s.inhibits);
        assert_eq!(suppressed_overflow_net(&s.inhibits, NetId::Msaw), 0);
        assert_eq!(status(&s, NetId::Msaw).state, degraded(3));
        // A cycle that loses none leaves it; one that loses two more adds them.
        latch_lost_suppressions(&mut s);
        assert_eq!(status(&s, NetId::Msaw).state, degraded(3));
        lose(&mut s, 2);
        latch_lost_suppressions(&mut s);
        suppressed_clear(&mut s.inhibits);
        assert_eq!(status(&s, NetId::Msaw).state, degraded(5));
        // The other nets lost nothing.
        for net in [
            NetId::ConflictAlert,
            NetId::AreaProximity,
            NetId::ApproachPath,
        ] {
            assert_eq!(status(&s, net).state, NetState::Running, "{net:?}");
        }
        // A real report on the net does not hide it: both are carried.
        state_report(
            &mut s.states,
            NetId::Msaw,
            NetReport::Degraded {
                reason: Reason::BudgetExceeded,
                area: NetArea::Whole,
                count: 2,
            },
            SECOND_NS,
            SECOND_NS,
        )
        .unwrap();
        let both = status(&s, NetId::Msaw);
        assert_eq!(
            both.state,
            NetState::Degraded {
                reason: Reason::BudgetExceeded,
                area: NetArea::Whole,
                count: 2
            }
        );
        assert_eq!(both.also.count(Reason::SuppressionLogFull), 5);
    }
    // REQ: OA-SAF-024
    #[test]
    fn a_full_suppression_log_in_a_surveillance_cycle_stays_latched_and_on_the_banner() {
        use oa_safety::inhibit::{
            inhibit_config_none, inhibit_create, inhibit_suppress, suppressed_overflow_net,
            InhibitRequest, SUPPRESSED_CAP,
        };
        use oa_safety::net::{net_status, NetState};
        let mut s = new_surveillance();
        let scan = |s: &mut Surveillance, t_ns: i64, seq: u64| {
            surveillance_begin(s, t_ns).expect("begin scan");
            let mut event = position(t_ns, t_ns, 0x123456, seq);
            event.identity.flight_gufi = 0x123456;
            surveillance_event(s, &event).expect("scan report is admitted");
            surveillance_finish(s, None).expect("scan completes")
        };
        scan(&mut s, SECOND_NS, 1);
        // The conflict-alert net lost entries to a full log within the next cycle: the log is
        // filled to its cap and two more are lost before the cycle runs and clears it.
        let mut config = inhibit_config_none();
        config.max_duration_ns[oa_safety::net::net_index(NetId::ConflictAlert)] =
            Some(3600 * SECOND_NS);
        config.max_start_ahead_ns = Some(3600 * SECOND_NS);
        config.max_extent_e7 = Some(100_000);
        let (lat, lon) = (410_000_000, -870_000_000);
        let vertices = [
            (lat - 1_000, lon - 1_000),
            (lat + 1_000, lon - 1_000),
            (lat + 1_000, lon + 1_000),
            (lat - 1_000, lon + 1_000),
        ];
        let request = InhibitRequest {
            net: NetId::ConflictAlert,
            vertices: &vertices,
            alt_low_ft: 0,
            alt_high_ft: 60_000,
            start_ns: 0,
            end_ns: 100 * SECOND_NS,
            reason: "LATCH CHECK",
            author: "TEST",
        };
        inhibit_create(&mut s.inhibits, &config, &request, 2 * SECOND_NS).unwrap();
        for _ in 0..SUPPRESSED_CAP + 2 {
            inhibit_suppress(
                &mut s.inhibits,
                NetId::ConflictAlert,
                lat,
                lon,
                Some(2000),
                2 * SECOND_NS,
            );
        }
        assert_eq!(
            suppressed_overflow_net(&s.inhibits, NetId::ConflictAlert),
            2
        );
        // The cycle runs: the table's own mark is cleared, the latch holds the two.
        let frame = scan(&mut s, 2 * SECOND_NS, 2);
        assert_eq!(frame.ca_suppressed.len(), SUPPRESSED_CAP);
        assert_eq!(frame.ca_suppressed_overflow, 2);
        assert_eq!(
            suppressed_overflow_net(&s.inhibits, NetId::ConflictAlert),
            0
        );
        // Over the next cycles, with nothing more lost, it is still there and still shown beside
        // the development-settings reason the net also carries.
        for (k, t_ns) in [(3u64, 3 * SECOND_NS), (4, 4 * SECOND_NS)] {
            let frame = scan(&mut s, t_ns, k);
            let status = net_status(&s.states, &s.inhibits, NetId::ConflictAlert, t_ns);
            assert_eq!(
                status.state,
                NetState::Degraded {
                    reason: Reason::DevelopmentParameters,
                    area: oa_safety::net::Area::Whole,
                    count: 0
                },
                "cycle {k}"
            );
            assert_eq!(
                status.also.count(Reason::SuppressionLogFull),
                2,
                "cycle {k}"
            );
            // The banner line the display writes for the net names it.
            let mut line = oa_display::core::text::text_new();
            assert!(oa_display::core::safety::net_also_line(&mut line, &status));
            assert_eq!(
                oa_display::core::text::text_str(&line),
                "CONFLICT ALERT ALSO: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN 2",
                "cycle {k}"
            );
            let _ = frame;
        }
    }

    /// A two-aircraft conflict-alert pair after two frames, and its current tracks.
    fn pair_session() -> (Surveillance, oa_ca::Alert, Vec<ObservedTrack>) {
        let mut s = new_surveillance();
        let mut current_tracks = Vec::new();
        for time in [SECOND_NS, 2 * SECOND_NS] {
            surveillance_begin(&mut s, time).expect("begin pair scan");
            for address in [0x123456, 0x123457] {
                let mut event = position(time, time, address, u64::try_from(time).unwrap());
                event.identity.flight_gufi = u128::from(address);
                surveillance_event(&mut s, &event).expect("position is admitted");
            }
            let frame = surveillance_finish(&mut s, None).expect("pair frame is rendered");
            current_tracks = frame.tracks;
        }
        let alert = ca_open(&s.ca)
            .first()
            .copied()
            .expect("the current tracker pair raises CA");
        (s, alert, current_tracks)
    }

    /// The text of every row of the scope list, in order.
    fn list_texts(list: &DisplayList) -> Vec<String> {
        (0..list.texts.x.len())
            .map(|row| text_at(list, row).to_owned())
            .collect()
    }

    fn callsign(name: &str) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[..name.len()].copy_from_slice(name.as_bytes());
        out
    }

    /// The connector lines of a rendered overlay, as (x0, y0, x1, y1) in sixteenths.
    fn connector_lines(s: &Surveillance) -> Vec<(i32, i32, i32, i32)> {
        let lines = &s.scope.list.lines;
        (0..lines.x0.len())
            .filter(|&i| lines.layer[i] == CA_CONNECTOR_LAYER)
            .map(|i| (lines.x0[i], lines.y0[i], lines.x1[i], lines.y1[i]))
            .collect()
    }

    // Mutation killed: a long label that cannot stay clear of other text, a doubt flag that does
    // not dash the connector, or a dashed connector that does not span the same two aircraft.
    // REQ: OA-DSP-090
    #[test]
    fn ca_label_is_short_and_a_doubted_pair_has_a_dashed_connector_over_the_same_span() {
        let (mut s, mut alert, tracks) = pair_session();
        let draw = |s: &mut Surveillance, alert: &oa_ca::Alert| {
            oa_display::list::list_clear(&mut s.scope.list);
            render_ca_overlay(
                &mut s.scope.list,
                &s.scope.view.proj,
                std::slice::from_ref(alert),
                &tracks,
                &mut Vec::new(),
            )
            .expect("the pair is drawn");
            (list_texts(&s.scope.list), connector_lines(s))
        };
        alert.flags = 0;
        let (texts, plain) = draw(&mut s, &alert);
        // One label, `CA`: neither identity nor `?`, whatever the callsigns are.
        assert_eq!(texts, ["CA"]);
        assert_eq!(plain.len(), 1);
        let (x0, y0, x1, y1) = plain[0];
        // Doubt flags of the alert, each on its own: 16 dashes, the first starting on the first
        // aircraft and the last ending on the second, each dash 1/31 of the span (rounded toward
        // zero in sixteenths) and the dashes in order along it.
        for flag in [
            oa_ca::AF_ALT_UNKNOWN,
            oa_ca::AF_RATE_UNKNOWN,
            oa_ca::AF_COAST,
            oa_ca::AF_UNCERTAIN,
            oa_ca::AF_IDENTITY_UNCONFIRMED,
        ] {
            let doubtful = oa_ca::Alert {
                flags: flag,
                ..alert
            };
            let (texts, dashes) = draw(&mut s, &doubtful);
            assert_eq!(texts, ["CA"], "flag {flag}");
            assert_eq!(dashes.len(), 16, "flag {flag}");
            assert_eq!((dashes[0].0, dashes[0].1), (x0, y0));
            assert_eq!((dashes[15].2, dashes[15].3), (x1, y1));
            for (index, dash) in dashes.iter().enumerate() {
                let at = |from: i32, to: i32, part: i64| {
                    (i64::from(from) + (i64::from(to) - i64::from(from)) * part / 31) as i32
                };
                let part = i64::try_from(index).unwrap() * 2;
                assert_eq!(
                    *dash,
                    (
                        at(x0, x1, part),
                        at(y0, y1, part),
                        at(x0, x1, part + 1),
                        at(y0, y1, part + 1)
                    ),
                    "dash {index}"
                );
            }
        }
        // Flags that are not doubt about the aircraft leave the connector solid.
        for flag in [
            oa_ca::AF_RADAR_ONLY,
            oa_ca::AF_ONE_GROUND,
            oa_ca::AF_SUPPRESSED,
            oa_ca::AF_GROUND_CLOSED,
        ] {
            let plain_flag = oa_ca::Alert {
                flags: flag,
                ..alert
            };
            assert_eq!(draw(&mut s, &plain_flag).1, plain, "flag {flag}");
        }
    }

    // Mutation killed: dash every doubted connector without a bound, or stop dashing early.
    // REQ: OA-DSP-090
    #[test]
    fn only_the_first_64_doubted_connectors_of_a_frame_are_dashed() {
        let (s, alert, tracks) = pair_session();
        let doubted = oa_ca::Alert {
            flags: oa_ca::AF_COAST,
            ..alert
        };
        // 66 identical doubted pairs: 64 dashed (16 lines each), then 2 solid, and 66 labels.
        let alerts = vec![doubted; 66];
        let mut list = oa_display::list::list_new(oa_display::list::ListCaps {
            lines: 64 * 16 + 2,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 66,
            text_bytes: 66 * 2,
        })
        .expect("list for the connectors");
        let stats = render_ca_overlay(
            &mut list,
            &s.scope.view.proj,
            &alerts,
            &tracks,
            &mut Vec::new(),
        )
        .expect("every pair is drawn");
        assert_eq!(stats.pairs_drawn, 66);
        assert_eq!(list.lines.x0.len(), 64 * 16 + 2);
        assert_eq!(list.texts.x.len(), 66);
    }

    // Mutation killed: show the callsign when it is not plain text, drop the doubt mark from a
    // row, or put the reason before the pair.
    // REQ: OA-DSP-090
    #[test]
    fn ca_list_rows_carry_the_identities_the_doubt_and_the_reason() {
        let (_, alert, _) = pair_session();
        let mut names = CaNames::new();
        let row = |flags: u16, state, names: &CaNames| {
            ca_list_row(&oa_ca::Alert { flags, ..alert }, state, names)
        };
        // Addresses 0x123456 and 0x123457 read as six hex digits when there is no callsign.
        assert_eq!(row(0, CaPairState::Drawn, &names), "123456/123457");
        names.insert(0x123456, callsign("UAL123"));
        assert_eq!(row(0, CaPairState::Drawn, &names), "UAL123/123457");
        names.insert(0x123457, callsign("DAL9"));
        assert_eq!(row(0, CaPairState::Drawn, &names), "UAL123/DAL9");
        // The pair is read in the alert's order, not sorted by name.
        let swapped = oa_ca::Alert {
            addr_a: alert.addr_b,
            addr_b: alert.addr_a,
            flags: 0,
            ..alert
        };
        assert_eq!(
            ca_list_row(&swapped, CaPairState::Drawn, &names),
            "DAL9/UAL123"
        );
        // Doubt is a `?` after the pair, and the reason follows it.
        assert_eq!(
            row(oa_ca::AF_COAST, CaPairState::OffMap, &names),
            "UAL123/DAL9? OFF MAP"
        );
        assert_eq!(
            row(0, CaPairState::NoPosition, &names),
            "UAL123/DAL9 NO POSITION"
        );
        assert_eq!(
            row(oa_ca::AF_RADAR_ONLY, CaPairState::Suppressed, &names),
            "UAL123/DAL9 SUPPRESSED"
        );
        // A callsign that is not plain letters and digits is never shown; the address is.
        names.insert(0x123456, callsign("A B"));
        assert_eq!(row(0, CaPairState::Drawn, &names), "123456/DAL9");
    }

    // Mutation killed: the doubt masks omit one flag or take one that is not doubt.
    // REQ: OA-DSP-090
    #[test]
    fn doubt_masks_match_the_published_alert_flags_exactly() {
        // CA: altitude unknown, rate unknown, coast, uncertain, identity unconfirmed.
        for flag in [1u16, 64, 2, 4, 16] {
            assert!(ca_doubt(flag), "CA flag {flag}");
        }
        // Radar only (8), one on the ground (32), suppressed (128), ground closed (256): not doubt.
        for flag in [0u16, 8, 32, 128, 256] {
            assert!(!ca_doubt(flag), "CA flag {flag}");
        }
        // MSAW: rate unknown (1), coast (2), uncertain (4), identity unconfirmed (16), stale
        // altitude extrapolated (256).
        for flag in [1u16, 2, 4, 16, 256] {
            assert!(msaw_doubt(flag), "MSAW flag {flag}");
        }
        // Radar only (8), partial coverage (32), ground unknown (64), QNH missing (128), cold
        // flags (512, 1024, 4096), wide uncertainty (2048): carried by the alert, not marker doubt.
        for flag in [0u16, 8, 32, 64, 128, 512, 1024, 2048, 4096] {
            assert!(!msaw_doubt(flag), "MSAW flag {flag}");
        }
        // The named constants are the ones tested above.
        assert_eq!(CA_DOUBT_FLAGS, 1 | 64 | 2 | 4 | 16);
        assert_eq!(MSAW_DOUBT_FLAGS, 1 | 2 | 4 | 16 | 256);
    }

    /// The padded bounds of every text row of `list`, less the rows' own 2 px margin.
    fn ink_boxes(list: &DisplayList) -> Vec<(usize, TextBounds)> {
        (0..list.texts.x.len())
            .map(|row| {
                let b = text_row_bounds(list, row).expect("row bounds");
                (
                    row,
                    TextBounds {
                        x0: b.x0 + 2,
                        y0: b.y0 + 2,
                        x1: b.x1 - 2,
                        y1: b.y1 - 2,
                    },
                )
            })
            .collect()
    }

    /// The first two rows of `list` whose boxes intersect, if any: the frame check for rows.
    fn first_intersecting_rows(list: &DisplayList) -> Option<(usize, usize)> {
        let boxes = ink_boxes(list);
        for (i, (a, ba)) in boxes.iter().enumerate() {
            for (b, bb) in boxes.iter().skip(i + 1) {
                if ba.x0 < bb.x1 && bb.x0 < ba.x1 && ba.y0 < bb.y1 && bb.y0 < ba.y1 {
                    return Some((*a, *b));
                }
            }
        }
        None
    }

    /// The highest pixel row at or under `from_px` (the foot of the status strip, whose own rows
    /// share these layers) that any traffic element of `list` reaches: trails, leaders, symbols,
    /// data blocks (layers 7 to 10), the conflict connectors and the pair labels. `None` for none.
    fn highest_traffic_px(list: &DisplayList, from_px: i32) -> Option<i32> {
        use oa_display::core::traffic::{LAYER_BLOCK, LAYER_TRAIL};
        let traffic =
            |layer: u8| (LAYER_TRAIL..=LAYER_BLOCK).contains(&layer) || layer == CA_CONNECTOR_LAYER;
        let mut top: Option<i32> = None;
        let mut take = |y16: i32| {
            let px = y16.div_euclid(16);
            if px >= from_px {
                top = Some(top.map_or(px, |t| t.min(px)));
            }
        };
        for i in 0..list.lines.y0.len() {
            if traffic(list.lines.layer[i]) {
                take(list.lines.y0[i].min(list.lines.y1[i]));
            }
        }
        for i in 0..list.circles.y.len() {
            if traffic(list.circles.layer[i]) {
                take(list.circles.y[i] - list.circles.r[i]);
            }
        }
        for i in 0..list.polylines.start.len() {
            if traffic(list.polylines.layer[i]) {
                let start = list.polylines.start[i] as usize;
                for v in start..start + list.polylines.len[i] as usize {
                    take(list.poly_y[v]);
                }
            }
        }
        for row in 0..list.texts.x.len() {
            let layer = list.texts.layer[row];
            if traffic(layer) || (layer == CA_LABEL_LAYER && text_at(list, row) == "CA") {
                take(text_row_bounds(list, row).expect("row bounds").y0 * 16);
            }
        }
        top
    }

    // The frame check for a frame that has the band: the alert lists, full and with OFF MAP rows,
    // stand in the band at the reference size and at 17 px with no two rows intersecting (the
    // check finds a crossing when there is one), and no traffic element of a frame with traffic
    // reaches up into the band, even for aircraft whose position lies above the radar rectangle.
    // REQ: OA-DSP-129
    #[test]
    fn full_alert_lists_stand_in_their_band_clear_of_traffic_at_10_and_17_px() -> Result<(), String>
    {
        use oa_scope_replay::position::{position_sizes, PositionSettings};
        let big = SurveillanceProfile {
            frame_width: 2048,
            frame_height: 1080,
            ..DEFAULT_SURVEILLANCE_PROFILE
        };
        let caps = oa_display::list::ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 64,
            text_bytes: 4096,
        };
        // The check itself: rows one pitch apart at size 10 are clear, 4 px apart are not.
        let mut crossing = oa_display::list::list_new(caps).map_err(err)?;
        for y in [100, 116, 120] {
            oa_display::core::list::push_text(
                &mut crossing,
                (80 * 16, y * 16),
                10,
                oa_display::core::list::ALIGN_LEFT,
                oa_display::core::palette::ALERT,
                CA_LABEL_LAYER,
                "ABCDEFGH",
            )
            .map_err(err)?;
        }
        assert_eq!(first_intersecting_rows(&crossing), Some((1, 2)));
        for (pitch_um, distance_mm, size, band) in [(350, 500, 10u8, 172u32), (250, 600, 17, 252)] {
            let settings = PositionSettings {
                pitch_um,
                distance_mm,
                brightness_pct: None,
            };
            let sizes = position_sizes(&settings)?;
            assert_eq!(sizes.alert_list, size);
            let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), big)?;
            surveillance_set_position(&mut s, &settings)?;
            let status = regional_status_plan_for(&sizes)?.top_inset_px();
            let proj = s.scope.view.proj;
            assert_eq!(proj.top_inset, status + band, "{size} px");
            // Traffic: two aircraft close together at the centre, one inside the range near the
            // top edge of the radar rectangle, and one beyond it.
            for time in [SECOND_NS, 2 * SECOND_NS] {
                surveillance_begin(&mut s, time)?;
                // 1.4 degrees of latitude is about 84 NM of the 100 NM range, 2.2 about 132.
                for (address, lat_e7) in [
                    (0x123456, 410_000_000),
                    (0x123457, 410_050_000),
                    (0x123458, 410_000_000 + 14_000_000),
                    (0x123459, 410_000_000 + 22_000_000),
                ] {
                    let mut event = position(time, time, address, u64::try_from(time).unwrap());
                    event.identity.flight_gufi = u128::from(address);
                    if let EventKind::Position { latitude_e7, .. } = &mut event.kind {
                        *latitude_e7 = lat_e7;
                    }
                    surveillance_event(&mut s, &event)?;
                }
                surveillance_finish(&mut s, None)?;
            }
            let frame_top = highest_traffic_px(&s.scope.list, i32::try_from(status).unwrap())
                .expect("the frame has traffic");
            let top = i32::try_from(proj.top_inset).unwrap();
            assert!(
                frame_top >= top,
                "{size} px: traffic reaches {frame_top}, radar top {top}"
            );
            // The lists, full: 12 pairs and 12 terrain entries, every one OFF MAP and doubted.
            let (_, alert, _) = pair_session();
            let mut list = oa_display::list::list_new(caps).map_err(err)?;
            let names = CaNames::new();
            let pairs: Vec<_> = (0..12u32)
                .map(|i| {
                    (
                        oa_ca::Alert {
                            addr_a: 0x1000_0000 + i,
                            addr_b: 0x2000_0000 + i,
                            flags: oa_ca::AF_COAST,
                            ..alert
                        },
                        CaPairState::OffMap,
                    )
                })
                .collect();
            render_ca_list_with(&mut list, &proj, &pairs, &names, 3, &sizes)?;
            let entries: Vec<_> = (0..12u32)
                .map(|i| MsawListEntry {
                    address: 0x3000_0000 + i,
                    state: oa_display::core::alert_markers::MarkerState::Warning,
                    doubt: true,
                    place: MsawPlace::OffMap,
                })
                .collect();
            render_msaw_list_with(&mut list, &proj, &entries, &names, &sizes)?;
            let shown = list_texts(&list);
            assert!(shown.iter().any(|r| r.ends_with("? OFF MAP")), "{shown:?}");
            assert!(shown[0].starts_with("CA 12 (+4 NOT LISTED)"), "{shown:?}");
            // CA: heading, doubt note and eight rows; terrain: heading and eight rows.
            assert_eq!(shown.len(), 10 + 9, "{shown:?}");
            assert_eq!(first_intersecting_rows(&list), None, "{size} px: {shown:?}");
            // Every row stands in the band: under the status strip, above the radar rectangle.
            for (row, b) in ink_boxes(&list) {
                let status = i32::try_from(status).unwrap();
                assert!(
                    b.y0 >= status && b.y1 <= top,
                    "{size} px row {row}: {b:?} band {status}..{top}"
                );
                assert!(
                    b.x0 >= 0 && b.x1 <= 2048,
                    "{size} px row {row} is cut by the frame"
                );
            }
            // And no row reaches the radar rectangle where the traffic of the frame is.
            assert!(
                frame_top
                    >= ink_boxes(&list)
                        .iter()
                        .map(|(_, b)| b.y1)
                        .max()
                        .unwrap_or(0)
            );
        }
        Ok(())
    }

    // A connector is cut at the foot of the band, in sixteenths, and only where it crosses it.
    // REQ: OA-DSP-129
    #[test]
    fn a_connector_is_cut_where_it_crosses_the_foot_of_the_band() {
        assert_eq!(
            clip_below((100, 1600), (100, 0), 800),
            ((100, 1600), (100, 800))
        );
        // At a slant, either way round: halfway up, so halfway across.
        assert_eq!(
            clip_below((0, 1600), (400, 0), 800),
            ((0, 1600), (200, 800))
        );
        assert_eq!(
            clip_below((400, 0), (0, 1600), 800),
            ((200, 800), (0, 1600))
        );
        // A point on the floor row is under it; wholly under or wholly above is left alone.
        assert_eq!(clip_below((0, 800), (0, 1600), 800), ((0, 800), (0, 1600)));
        assert_eq!(
            clip_below((0, 900), (50, 1000), 800),
            ((0, 900), (50, 1000))
        );
        assert_eq!(clip_below((0, 100), (50, 700), 800), ((0, 100), (50, 700)));
        // One row above the floor is cut to it.
        assert_eq!(clip_below((0, 1601), (0, 799), 800), ((0, 1601), (0, 800)));
    }

    // Mutation killed: drop a pair that cannot be drawn from the list, mis-sort the problem pairs
    // behind the drawn ones, or mis-count the heading at the row limit.
    // REQ: OA-DSP-091
    #[test]
    fn ca_list_has_every_active_pair_with_the_reason_it_cannot_be_drawn() {
        let (s, alert, _) = pair_session();
        let pair = |a: u32, b: u32, state| {
            (
                oa_ca::Alert {
                    addr_a: a,
                    addr_b: b,
                    ..alert
                },
                state,
            )
        };
        let mut list = oa_display::list::list_new(oa_display::list::ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 16,
            text_bytes: 1024,
        })
        .expect("list for the CA list");
        let proj = &s.scope.view.proj;
        let mut names = CaNames::new();
        names.insert(0x10, callsign("AAL1"));

        // Four pairs, one of each state, drawn first in the input: the three that cannot be seen
        // come first and the drawn one last, in input order within each group.
        let pairs = [
            pair(0x10, 0x11, CaPairState::Drawn),
            pair(0x20, 0x21, CaPairState::OffMap),
            pair(0x30, 0x31, CaPairState::NoPosition),
            pair(0x40, 0x41, CaPairState::Suppressed),
        ];
        let stats = render_ca_list(&mut list, proj, &pairs, &names, 0).expect("four pairs fit");
        assert_eq!(
            stats,
            CaListStats {
                total: 4,
                not_listed: 0
            }
        );
        assert_eq!(
            list_texts(&list),
            [
                "CA 4",
                "000020/000021 OFF MAP",
                "000030/000031 NO POSITION",
                "000040/000041 SUPPRESSED",
                "AAL1/000011",
            ]
        );
        // Right aligned 8 px from the right edge, first row 8 px below the status band and 16 px
        // between rows, in sixteenths, in the alert colour at size 10.
        let top = i32::try_from(proj.top_inset).unwrap() + 8;
        let right = (i32::try_from(proj.width).unwrap() - 8) * 16;
        for row in 0..5usize {
            assert_eq!(list.texts.x[row], right);
            assert_eq!(
                list.texts.y[row],
                (top + 16 * i32::try_from(row).unwrap()) * 16
            );
            assert_eq!(list.texts.align[row], oa_display::list::ALIGN_RIGHT);
            assert_eq!(list.texts.colour[row], oa_display::palette::ALERT);
            assert_eq!(list.texts.size[row], 10);
        }

        // Exactly eight pairs fit: no `NOT LISTED`. Nine do not: the heading counts the one left
        // off, and it is a drawn pair (the suppressed one, which cannot be seen, is listed).
        for (count, expected_heading) in [(8usize, "CA 8"), (9, "CA 9 (+1 NOT LISTED)")] {
            oa_display::list::list_clear(&mut list);
            let mut many: Vec<_> = (0..count - 1)
                .map(|i| pair(0x100 + i as u32, 0x200 + i as u32, CaPairState::Drawn))
                .collect();
            many.push(pair(0x900, 0x901, CaPairState::Suppressed));
            let stats = render_ca_list(&mut list, proj, &many, &names, 0).expect("rows fit");
            assert_eq!(stats.total as usize, count);
            assert_eq!(stats.not_listed as usize, count - 8);
            let shown = list_texts(&list);
            assert_eq!(shown[0], expected_heading);
            assert_eq!(shown.len(), 1 + 8);
            assert_eq!(shown[1], "000900/000901 SUPPRESSED");
            if count == 9 {
                // Pairs 0..7 are drawn and listed in order; the last one is not listed.
                assert_eq!(shown[8], "000106/000206");
                assert!(!shown.iter().any(|row| row.contains("000107")));
            }
        }

        // Eleven pairs, eight of which cannot be seen: every row is one of those eight, and the
        // heading counts the three drawn pairs left off.
        oa_display::list::list_clear(&mut list);
        let mut eleven: Vec<_> = (0..3)
            .map(|i| pair(0x100 + i, 0x200 + i, CaPairState::Drawn))
            .collect();
        eleven.extend((0..8).map(|i| pair(0x300 + i, 0x400 + i, CaPairState::OffMap)));
        let stats = render_ca_list(&mut list, proj, &eleven, &names, 0).expect("rows fit");
        assert_eq!(
            stats,
            CaListStats {
                total: 11,
                not_listed: 3
            }
        );
        let shown = list_texts(&list);
        assert_eq!(shown[0], "CA 11 (+3 NOT LISTED)");
        assert!(shown[1..].iter().all(|row| row.ends_with(" OFF MAP")));
        assert_eq!(shown.len(), 9);

        // No active pair: nothing at all is drawn.
        oa_display::list::list_clear(&mut list);
        assert_eq!(
            render_ca_list(&mut list, proj, &[], &names, 0).expect("empty list"),
            CaListStats::default()
        );
        assert!(list.texts.x.is_empty());
    }

    // Mutation killed: a rendered frame that lists only the pairs it presents, leaving a suppressed
    // pair off the screen, or one that names no callsign.
    // REQ: OA-DSP-090, OA-DSP-091
    #[test]
    fn a_frame_lists_every_active_pair_including_the_suppressed_one_and_names_callsigns() {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin first scan");
        for address in [0x123456, 0x123457, 0x123458, 0x123459] {
            let mut event = position(SECOND_NS, SECOND_NS, address, 1);
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(&mut s, &event).expect("first scan input is admitted");
        }
        surveillance_finish(&mut s, None).expect("first frame");
        surveillance_begin(&mut s, 2 * SECOND_NS).expect("begin second scan");
        let mut policy = oa_safety::inhibit::inhibit_config_none();
        policy.max_alert_suppression_ns = Some(5 * SECOND_NS);
        oa_safety::inhibit::pair_suppress_create(
            &mut s.inhibits,
            &policy,
            &oa_safety::inhibit::PairSuppressRequest {
                addr_a: 0x123456,
                addr_b: 0x123457,
                alert_start_ns: 2 * SECOND_NS,
                start_ns: 2 * SECOND_NS,
                end_ns: 5 * SECOND_NS,
                text: oa_safety::inhibit::AlertControlText {
                    reason: "SECTOR COORDINATION",
                    author: "SUP A",
                },
            },
            2 * SECOND_NS,
        )
        .expect("pair control is admitted before the scan");
        for address in [0x123456, 0x123457, 0x123458, 0x123459] {
            let mut event = position(2 * SECOND_NS, 2 * SECOND_NS, address, 2);
            event.identity.flight_gufi = u128::from(address);
            if address == 0x123458 {
                if let EventKind::Position { track_callsign, .. } = &mut event.kind {
                    *track_callsign = Some(callsign("UAL123"));
                }
            }
            surveillance_event(&mut s, &event).expect("second scan input is admitted");
        }
        let frame = surveillance_finish(&mut s, None).expect("frame with a suppressed pair");
        let texts = list_texts(&s.scope.list);
        // Every active pair: the presented ones plus the one suppressed.
        let active = frame.ca_open.len() + 1;
        assert_eq!(ca_open(&s.ca).len(), active);
        assert!(texts.contains(&format!("CA {active}")), "{texts:?}");
        assert!(texts.contains(&"123456/123457 SUPPRESSED".to_owned()));
        // The suppressed pair has no connector label; every presented pair has exactly one.
        assert_eq!(ca_overlay_labels(&s), frame.ca_open.len());
        let named = frame
            .ca_open
            .iter()
            .find(|alert| (alert.addr_a, alert.addr_b) == (0x123458, 0x123459))
            .expect("the unsuppressed pair is presented");
        // The pairs the frame did not hide are listed without a reason (and with `?` for doubt).
        let doubt = if ca_doubt(named.flags) { "?" } else { "" };
        assert!(
            texts.contains(&format!("UAL123/123459{doubt}")),
            "{texts:?}"
        );
        // The data time and its age at the session clock: the newest update is the 2 s scan.
        assert!(
            texts.contains(&"DATA 00:00:02 AGE 0 S".to_owned()),
            "{texts:?}"
        );
    }

    /// One track a second apart for as many frames as `owners` has entries, each frame with its
    /// flight's owner; the scope is the position `scope_unit`. Returns, per frame, the owned and
    /// not-owned counts and the frame digest.
    fn run_ownership(
        scope_unit: Option<[u8; 8]>,
        owners: &[Option<[u8; 8]>],
    ) -> Result<Vec<(u32, u32, [u8; 32])>, String> {
        Ok(run_ownership_texts(scope_unit, owners)?
            .into_iter()
            .map(|(o, n, d, _)| (o, n, d))
            .collect())
    }

    /// Owned count, not-owned count, frame digest and block text rows of one frame.
    type OwnershipFrame = (u32, u32, [u8; 32], Vec<String>);

    /// [`run_ownership`] with the frame's block text rows (layer of the data blocks) as well.
    fn run_ownership_texts(
        scope_unit: Option<[u8; 8]>,
        owners: &[Option<[u8; 8]>],
    ) -> Result<Vec<OwnershipFrame>, String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.scope_unit = scope_unit;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        let owner = std::cell::Cell::new(None);
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: owner.get(),
            })
        };
        let mut out = Vec::new();
        for (index, &frame_owner) in owners.iter().enumerate() {
            let time = SECOND_NS * i64::try_from(index + 1).map_err(|_| "step")?;
            owner.set(frame_owner);
            surveillance_begin(&mut s, time)?;
            let event = position_with(
                time,
                0x123456,
                u64::try_from(index + 1).map_err(|_| "step")?,
                -870_000_000,
                10_000,
                Some(30_000),
            );
            surveillance_event(&mut s, &event)?;
            let frame = surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?;
            let stats = frame.traffic_stats.ok_or("scope not rendered")?;
            let rows = (0..s.scope.list.texts.x.len())
                .filter(|&i| s.scope.list.texts.layer.get(i) == Some(&LAYER_BLOCK))
                .filter_map(|i| {
                    let start = *s.scope.list.texts.start.get(i)? as usize;
                    let len = *s.scope.list.texts.len.get(i)? as usize;
                    s.scope.list.text.get(start..start + len).map(str::to_owned)
                })
                .collect();
            out.push((
                stats.owned_tracks,
                stats.not_owned_tracks,
                frame.frame_sha256,
                rows,
            ));
        }
        Ok(out)
    }

    /// Digest, pixels and block-layer text sizes of one frame.
    type ViewFrame = ([u8; 32], Vec<u8>, Vec<u8>);

    /// Three frames of one track under `profile`: the digest, the pixels and the sizes of the
    /// data-block text rows of each.
    fn run_view(profile: SurveillanceProfile) -> Result<Vec<ViewFrame>, String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        let mut out = Vec::new();
        for index in 0..3usize {
            let time = SECOND_NS * i64::try_from(index + 1).map_err(|_| "step")?;
            surveillance_begin(&mut s, time)?;
            let event = position_with(
                time,
                0x123456,
                u64::try_from(index + 1).map_err(|_| "step")?,
                -870_000_000,
                10_000,
                Some(30_000),
            );
            surveillance_event(&mut s, &event)?;
            let frame = surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?;
            let sizes = (0..s.scope.list.texts.x.len())
                .filter(|&i| s.scope.list.texts.layer.get(i) == Some(&LAYER_BLOCK))
                .filter_map(|i| s.scope.list.texts.size.get(i).copied())
                .collect();
            out.push((frame.frame_sha256, s.scope.buf.clone(), sizes));
        }
        Ok(out)
    }

    fn with_view(f: impl FnOnce(&mut SurveillanceProfile)) -> SurveillanceProfile {
        let mut p = DEFAULT_SURVEILLANCE_PROFILE;
        f(&mut p);
        p
    }

    // No brightness and 100 percent leave every frame byte for byte as it was; 80 percent dims
    // every pixel by the module's own rule and changes the digest.
    // REQ: OA-DSP-123
    #[test]
    fn absent_and_full_brightness_leave_frames_byte_identical_and_a_dimmer_one_dims_every_pixel(
    ) -> Result<(), String> {
        let none = run_view(DEFAULT_SURVEILLANCE_PROFILE)?;
        let full = run_view(with_view(|p| p.brightness_pct = Some(100)))?;
        assert_eq!(none, full);
        let dim = run_view(with_view(|p| p.brightness_pct = Some(80)))?;
        for (a, b) in none.iter().zip(&dim) {
            assert_ne!(a.0, b.0);
            assert_eq!(a.1.len(), b.1.len());
            for (x, y) in a.1.chunks_exact(4).zip(b.1.chunks_exact(4)) {
                let was = u32::from_le_bytes(x.try_into().unwrap());
                let now = u32::from_le_bytes(y.try_into().unwrap());
                assert_eq!(now, oa_display::core::profile::dim_colour(was, 80));
            }
        }
        Ok(())
    }

    // The floor of the module's brightness steps holds in the session: 70 is accepted, 65, 72 and
    // 105 are refused by name at startup.
    // REQ: OA-DSP-123
    #[test]
    fn a_brightness_below_the_floor_or_off_a_step_is_refused_at_startup_by_name() {
        for pct in [70u8, 75, 100] {
            assert!(
                surveillance_new_with_profile(
                    test_model(),
                    test_config(100.0),
                    with_view(|p| p.brightness_pct = Some(pct))
                )
                .is_ok(),
                "{pct}"
            );
        }
        for (pct, word) in [
            (65u8, "BelowFloor(65)"),
            (72, "NotAStep(72)"),
            (105, "AboveFull(105)"),
        ] {
            let e = surveillance_new_with_profile(
                test_model(),
                test_config(100.0),
                with_view(|p| p.brightness_pct = Some(pct)),
            )
            .err()
            .expect("refused");
            assert!(e.contains("brightness refused") && e.contains(word), "{e}");
        }
    }

    // The refusal names the rows that do not follow a profile, and no row that does.
    // REQ: OA-DSP-122
    #[test]
    fn the_viewing_profile_refusal_names_only_the_rows_that_do_not_follow_it() {
        let named = rows_not_following_profile();
        assert!(!named.contains("data blocks"), "{named}");
        for row in ["legend and hidden legend", "coast list", "status area"] {
            assert!(named.contains(row), "{row}: {named}");
        }
        assert!(PROFILE_ROWS.iter().any(|&(_, wired)| wired));
        assert_eq!(
            PROFILE_ROWS.iter().filter(|r| !r.1).count(),
            named.split(", ").count()
        );
    }

    // A viewing profile sizes the data blocks; none leaves them at 10 px; a half profile or an
    // out-of-range one is refused by name.
    // REQ: OA-DSP-122
    #[test]
    fn a_viewing_profile_sizes_the_blocks_and_a_bad_one_is_refused_by_name() -> Result<(), String> {
        let none = run_view(DEFAULT_SURVEILLANCE_PROFILE)?;
        // The other text on this layer is 12 px; the data block is the 10 px (none) or 17 px row.
        assert!(none
            .iter()
            .skip(1)
            .all(|f| f.2.contains(&10) && !f.2.contains(&17)));
        // Until every row follows the profile, a valid one is refused by name.
        let e = surveillance_new_with_profile(
            test_model(),
            test_config(100.0),
            with_view(|p| {
                p.pitch_um = Some(250);
                p.distance_mm = Some(600);
            }),
        )
        .err()
        .expect("refused");
        assert!(
            e.starts_with("viewing profile not supported yet: rows that do not follow it: ")
                && e.contains("legend")
                && e.contains("coast list"),
            "{e}"
        );
        let refuse = |p: SurveillanceProfile| {
            surveillance_new_with_profile(test_model(), test_config(100.0), p)
                .err()
                .expect("refused")
        };
        // The profile check itself refuses either value alone, whatever is checked before it.
        for only in [
            with_view(|p| p.pitch_um = Some(250)),
            with_view(|p| p.distance_mm = Some(500)),
        ] {
            let e = refuse_unsupported_viewing_profile(&only).err();
            assert!(e.is_some_and(|e| e.contains("not supported yet")));
        }
        let e = refuse(with_view(|p| p.pitch_um = Some(250)));
        assert!(e.contains("both pitch_um and distance_mm"), "{e}");
        let e = refuse(with_view(|p| p.distance_mm = Some(600)));
        assert!(e.contains("both pitch_um and distance_mm"), "{e}");
        let e = refuse(with_view(|p| {
            p.pitch_um = Some(49);
            p.distance_mm = Some(600);
        }));
        assert!(
            e.contains("viewing profile refused") && e.contains("PitchOutOfRange(49)"),
            "{e}"
        );
        let e = refuse(with_view(|p| {
            p.pitch_um = Some(250);
            p.distance_mm = Some(299);
        }));
        assert!(e.contains("DistanceOutOfRange(299)"), "{e}");
        Ok(())
    }

    // A position profile set before the first frame sizes every row and the blocks and is held
    // against the frame; a bad one, or one after a frame, is refused with nothing changed.
    // REQ: OA-DSP-127
    #[test]
    fn a_position_profile_is_applied_before_the_first_frame_and_refused_by_name_otherwise(
    ) -> Result<(), String> {
        use oa_scope_replay::position::{check_position_fit, position_sizes, PositionSettings};
        // The session's own 962 x 600 frame is under the strip's width at the 17 px profile (2033
        // px), so the profile is applied on a 3840 x 2160 frame.
        let big = SurveillanceProfile {
            frame_width: 3840,
            frame_height: 2160,
            ..DEFAULT_SURVEILLANCE_PROFILE
        };
        let new = || surveillance_new_with_profile(test_model(), test_config(100.0), big);
        let at = |pitch_um, distance_mm, brightness_pct| PositionSettings {
            pitch_um,
            distance_mm,
            brightness_pct,
        };
        // The reference position keeps the block size and sets the brightness.
        let mut s = new()?;
        surveillance_set_position(&mut s, &at(350, 500, Some(80)))?;
        assert_eq!((s.sizes.block, s.scope.cfg.style.block_px), (10, 10));
        assert_eq!(s.profile.brightness_pct, Some(80));
        // 17 px blocks: applied when the frame holds the rows, else refused with the library's text.
        let mut s = new()?;
        let wide = at(250, 600, None);
        let sizes = position_sizes(&wide)?;
        let strip = oa_display::core::status_strip::RegionalStripProfile {
            max_data_blocks: s.profile.max_tracks,
            msaw_marker_budget: None,
            final_monitor_marker_budget: None,
        };
        let fit = check_position_fit(&sizes, strip, s.profile.frame_width, s.profile.frame_height);
        assert_eq!(fit, Ok(()));
        surveillance_set_position(&mut s, &wide)?;
        assert_eq!(
            (
                s.sizes.block,
                s.scope.cfg.style.block_px,
                s.scope.sizes.block
            ),
            (17, 17, 17)
        );
        // The 1920 x 1080 frame leaves a radar rectangle of at least 320 px under the band of the
        // alert lists (252 px at 17 px), so the scope's inset is the status plan's plus the band.
        assert_eq!(
            s.scope.view.proj.top_inset,
            regional_status_plan_for(&sizes)?.top_inset_px() + 252
        );
        // A value out of range is refused by name and nothing changes.
        let mut s = new()?;
        let e = surveillance_set_position(&mut s, &at(49, 600, None)).unwrap_err();
        assert!(e.contains("PitchOutOfRange(49)"), "{e}");
        let e = surveillance_set_position(&mut s, &at(250, 600, Some(65))).unwrap_err();
        assert!(e.contains("BelowFloor(65)"), "{e}");
        assert_eq!(
            (s.sizes, s.profile.brightness_pct),
            (TEXT_SIZES_TODAY, None)
        );
        // The default 962 x 600 frame is refused for any profile, naming the row.
        let mut small = surveillance_new_with_profile(
            test_model(),
            test_config(100.0),
            DEFAULT_SURVEILLANCE_PROFILE,
        )?;
        let e = surveillance_set_position(&mut small, &at(350, 500, None)).unwrap_err();
        assert!(
            e.contains(
                "the regional status strip needs 1200 x 360 px and the frame is 962 x 600 px"
            ),
            "{e}"
        );
        assert_eq!(small.sizes, TEXT_SIZES_TODAY);
        // After a frame it is refused with its reason, and the session is as it was.
        s.frames = 1;
        let e = surveillance_set_position(&mut s, &at(350, 500, None)).unwrap_err();
        assert_eq!(
            e,
            "position profile refused: the session has already drawn a frame"
        );
        Ok(())
    }

    // The unknown-ownership mark: only when the scope is a named position (ownership configured)
    // and the flight has no owner; never when owned, never when not owned, never without a unit.
    #[test]
    fn the_unknown_mark_shows_only_with_ownership_configured_and_no_entry_for_the_flight(
    ) -> Result<(), String> {
        let mine = *b"SECTOR1\0";
        let other = *b"SECTOR2\0";
        let marked = |rows: &[String]| rows.iter().filter(|r| r.contains('*')).count();
        let frames = run_ownership_texts(Some(mine), &[None, None, Some(mine), Some(other)])?;
        assert_eq!(marked(&frames[1].3), 1, "{:?}", frames[1].3);
        assert!(frames[1].3.iter().any(|r| r.ends_with('*')));
        assert_eq!(marked(&frames[2].3), 0, "owned: {:?}", frames[2].3);
        assert_eq!(marked(&frames[3].3), 0, "not owned: {:?}", frames[3].3);
        let none = run_ownership_texts(None, &[None, None, Some(mine)])?;
        assert!(none.iter().skip(1).all(|f| !f.3.is_empty()));
        for f in &none {
            assert_eq!(marked(&f.3), 0, "no ownership configured: {:?}", f.3);
        }
        Ok(())
    }

    // With no scope unit nothing is marked, whoever owns the flight: the frame is the one of a
    // flight with no owner.
    // REQ: OA-DSP-104
    #[test]
    fn with_no_scope_unit_the_frame_is_the_same_whoever_owns_the_flight() -> Result<(), String> {
        let owned = run_ownership(None, &[Some(*b"SECTOR1\0"); 3])?;
        let none = run_ownership(None, &[None; 3])?;
        assert_eq!(owned, none);
        assert!(owned.iter().all(|&(o, n, _)| (o, n) == (0, 0)));
        Ok(())
    }

    // The flight's owner is this scope's unit: owned. Another unit's: not owned, a different
    // frame. A flight with no view stays as unset. A handoff changes the colour on the next frame.
    // REQ: OA-DSP-104
    #[test]
    fn a_scope_unit_marks_owned_and_not_owned_and_a_handoff_flips_it() -> Result<(), String> {
        let mine = *b"SECTOR1\0";
        let other = *b"SECTOR2\0";
        let unit = Some(mine);
        let frames = run_ownership(unit, &[None, Some(mine), Some(other), Some(mine), None])?;
        let counts: Vec<_> = frames.iter().map(|&(o, n, _)| (o, n)).collect();
        assert_eq!(counts, [(0, 0), (1, 0), (0, 1), (1, 0), (0, 0)]);
        let plain = run_ownership(None, &[None; 5])?;
        // Not owned is green, as an unknown owner is: the owned frame is the one that differs.
        assert_ne!(frames[1].2, plain[1].2);
        assert_ne!(frames[1].2, frames[2].2);
        // A flight with no owner, with a scope unit configured, carries the unknown mark; with no
        // scope unit it is the plain frame.
        assert_ne!(frames[4].2, plain[4].2);
        Ok(())
    }

    /// A rendered session, the default profile but for the frozen limit.
    fn session_with_frozen_limit(limit_ns: i64) -> Result<Surveillance, String> {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.frozen_limit_ns = limit_ns;
        surveillance_new_with_profile(test_model(), test_config(100.0), profile)
    }

    // Mutation killed: a frozen limit that is not the profile's, and a data age that does not turn
    // alert with the picture-frozen state at that limit.
    // REQ: OA-DSP-092
    #[test]
    fn the_frozen_limit_comes_from_the_profile_and_drives_the_banner_and_the_data_age() {
        // The last track update is at 1 s; the frame is at 12 s: the data is 11 s old.
        let run = |limit_ns: i64| {
            let mut s = session_with_frozen_limit(limit_ns).expect("profile is valid");
            surveillance_begin(&mut s, SECOND_NS).expect("begin first scan");
            let mut event = position(SECOND_NS, SECOND_NS, 0x123456, 1);
            event.identity.flight_gufi = 0x123456;
            surveillance_event(&mut s, &event).expect("position is admitted");
            surveillance_finish(&mut s, None).expect("first frame");
            surveillance_begin(&mut s, 12 * SECOND_NS).expect("begin late scan");
            let frame = surveillance_finish(&mut s, None).expect("late frame");
            let texts = list_texts(&s.scope.list);
            let colour = (0..s.scope.list.texts.x.len())
                .find(|&row| text_at(&s.scope.list, row).starts_with("DATA "))
                .map(|row| s.scope.list.texts.colour[row]);
            (
                frame.safety_stats.expect("safety accounting").frozen,
                texts,
                colour,
            )
        };
        // 5 s: 11 s is over it, the banner says frozen and the age is in the alert colour.
        let (frozen, texts, colour) = run(5 * SECOND_NS);
        assert!(frozen);
        assert!(
            texts.contains(&"DATA 00:00:01 AGE 11 S".to_owned()),
            "{texts:?}"
        );
        assert_eq!(colour, Some(oa_display::palette::ALERT));
        // 30 s: the same data is not frozen, and the age is in the normal colour.
        let (frozen, texts, colour) = run(30 * SECOND_NS);
        assert!(!frozen);
        assert!(
            texts.contains(&"DATA 00:00:01 AGE 11 S".to_owned()),
            "{texts:?}"
        );
        assert_eq!(colour, Some(oa_display::palette::TEXT));
        // At exactly the limit the age is alert; one nanosecond over the limit it is too.
        assert!(run(11 * SECOND_NS).0);
        assert!(!run(11 * SECOND_NS + 1).0);
        // A limit that is not positive is refused when the session starts.
        for bad in [0, -SECOND_NS] {
            assert!(session_with_frozen_limit(bad)
                .err()
                .is_some_and(|error| error.contains("outside its bounded capacity contract")));
        }
    }

    // REQ: OA-DSP-117
    #[test]
    fn the_quick_look_sectors_are_those_entered_in_order_and_none_before() {
        use oa_display::core::ctl_tools::CtlCommand;
        let mut s = new_surveillance();
        assert!(surveillance_ctl_quick(&s).is_empty());
        surveillance_ctl_apply(&mut s, CtlCommand::Look(*b"ZAU12\0\0\0")).expect("first look");
        surveillance_ctl_apply(&mut s, CtlCommand::Look(*b"SECTOR1\0")).expect("second look");
        assert_eq!(
            surveillance_ctl_quick(&s),
            vec![*b"ZAU12\0\0\0", *b"SECTOR1\0"]
        );
    }

    // REQ: OA-DSP-117
    #[test]
    fn a_halo_is_in_the_display_list_while_entered_and_clearing_it_restores_the_frame() {
        use oa_display::core::ctl_tools::{CtlCommand, CtlKind};
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin scan");
        let mut event = position(SECOND_NS, SECOND_NS, 0x123456, 1);
        event.identity.flight_gufi = 0x123456;
        surveillance_event(&mut s, &event).expect("position is admitted");
        surveillance_finish(&mut s, None).expect("frame");
        for scan in 2..5 {
            surveillance_begin(&mut s, scan * SECOND_NS).expect("begin scan");
            let mut event = position(scan * SECOND_NS, scan * SECOND_NS, 0x123456, scan as u64);
            event.identity.flight_gufi = 0x123456;
            surveillance_event(&mut s, &event).expect("position is admitted");
            surveillance_finish(&mut s, None).expect("frame");
        }
        let interaction = oa_display::interaction::interaction_new();
        surveillance_present_controls(&mut s, &interaction, "").expect("plain controls");
        let plain = s.scope.list.circles.x.len();
        surveillance_ctl_apply(&mut s, CtlCommand::Halo(0x123456, 50)).expect("halo");
        surveillance_present_controls(&mut s, &interaction, "").expect("halo drawn");
        assert_eq!(s.scope.list.circles.x.len(), plain + 1, "one ring");
        surveillance_ctl_apply(&mut s, CtlCommand::Clear(CtlKind::All)).expect("clear");
        surveillance_present_controls(&mut s, &interaction, "").expect("cleared");
        assert_eq!(s.scope.list.circles.x.len(), plain);
    }

    // REQ: OA-UI-022, OA-DSP-112
    #[test]
    fn the_ownership_line_is_overlay_only_and_leaves_the_frame_digest_alone_without_it() {
        use oa_display::core::ownership::{OwnershipPhase, OwnershipStatus};
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin scan");
        surveillance_finish(&mut s, None).expect("frame");
        let interaction = oa_display::interaction::interaction_new();
        let plain =
            surveillance_present_controls(&mut s, &interaction, "").expect("plain controls");
        assert_eq!(surveillance_ownership_line_for_test(&s), (None, false));

        let status = OwnershipStatus {
            callsign: *b"ABC101\0\0",
            current_owner: *b"SECTOR1\0",
            phase: OwnershipPhase::Offered { to: *b"SECTOR2\0" },
        };
        surveillance_set_ownership(&mut s, Some(status.into()));
        let shown = surveillance_present_controls(&mut s, &interaction, "").expect("with line");
        assert_ne!(shown, plain, "the line is on the raster");
        assert_eq!(
            surveillance_ownership_line_for_test(&s),
            (
                Some("FLIGHT ABC101 OWNER SECTOR1 | OFFERED TO SECTOR2".to_owned()),
                false
            )
        );
        // Redrawing replaces the line rather than adding another.
        let again = surveillance_present_controls(&mut s, &interaction, "").expect("redraw");
        assert_eq!(again, shown);

        // Removing it returns the exact frame digest of a frame that never had one.
        surveillance_set_ownership(&mut s, None);
        let removed = surveillance_present_controls(&mut s, &interaction, "").expect("removed");
        assert_eq!(removed, plain);
        assert_eq!(surveillance_ownership_line_for_test(&s), (None, false));
    }

    // REQ: OA-UI-022, OA-DSP-112
    #[test]
    fn an_ownership_line_that_does_not_fit_is_left_out_and_reported_not_an_error() {
        use oa_display::core::ownership::{OwnershipPhase, OwnershipStatus};
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin scan");
        surveillance_finish(&mut s, None).expect("frame");
        let interaction = oa_display::interaction::interaction_new();
        let plain =
            surveillance_present_controls(&mut s, &interaction, "").expect("plain controls");
        let line = |callsign: &[u8; 8]| OwnershipStatus {
            callsign: *callsign,
            current_owner: *b"SECTOR1\0",
            phase: OwnershipPhase::Current,
        };
        // Identifiers the display cannot draw leave no line and fail nothing.
        surveillance_set_ownership(&mut s, Some(line(b"abc101\0\0").into()));
        let lower = surveillance_present_controls(&mut s, &interaction, "").expect("redraw");
        assert_eq!(lower, plain);
        assert_eq!(surveillance_ownership_line_for_test(&s), (None, false));
        // A frame with no room for the row leaves it out and says so.
        surveillance_set_ownership(&mut s, Some(line(b"ABC101\0\0").into()));
        let height = s.scope.view.proj.height;
        s.scope.view.proj.height = 40;
        let clipped = surveillance_present_controls(&mut s, &interaction, "").expect("redraw");
        s.scope.view.proj.height = height;
        assert_eq!(clipped, plain);
        assert_eq!(surveillance_ownership_line_for_test(&s), (None, true));
        // The flag follows the latest redraw.
        surveillance_present_controls(&mut s, &interaction, "").expect("redraw");
        assert_eq!(
            surveillance_ownership_line_for_test(&s),
            (
                Some("FLIGHT ABC101 OWNER SECTOR1 | CURRENT".to_owned()),
                false
            )
        );
    }

    // Mutation killed: return a constant digest from the plain control presenter, or present it
    // in another mode than surveillance.
    // REQ: OA-DSP-094
    #[test]
    fn the_plain_control_presenter_draws_the_surveillance_mode_and_returns_the_frame_digest() {
        use oa_display::core::status_strip::{regional_operator_mode_label, RegionalOperatorMode};
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin scan");
        surveillance_finish(&mut s, None).expect("frame");
        let interaction = oa_display::interaction::interaction_new();
        let digest =
            surveillance_present_controls(&mut s, &interaction, "").expect("plain controls");
        assert_ne!(digest, [0; 32]);
        let normal = regional_operator_mode_label(RegionalOperatorMode::Surveillance);
        assert!(list_texts(&s.scope.list).iter().any(|text| text == normal));
        let again = surveillance_present_controls_with_mode(&mut s, &interaction, normal, "")
            .expect("the same controls through the mode presenter");
        assert_eq!(digest, again);
    }

    // Mutation killed: let the deferred finish leave the controls redraw with a stale or missing
    // base, or let the deferral stay on after the finish.
    // REQ: OA-DSP-094
    #[test]
    fn a_finish_that_defers_its_raster_gives_the_same_controls_frame() {
        let interaction = oa_display::interaction::interaction_new();
        let mut frames = Vec::new();
        for defer in [false, true] {
            let mut s = new_surveillance();
            for step in 1..=3 {
                surveillance_begin(&mut s, step * SECOND_NS).expect("begin scan");
                surveillance_defer_raster_to_controls(&mut s, defer);
                let frame = surveillance_finish(&mut s, None).expect("frame");
                surveillance_defer_raster_to_controls(&mut s, false);
                assert_eq!(frame.frame_sha256 == [0; 32], defer);
                let digest = surveillance_present_controls(&mut s, &interaction, "")
                    .expect("plain controls");
                frames.push((digest, s.scope.buf.clone()));
            }
        }
        assert_eq!(frames[..3], frames[3..]);
    }

    // Mutation killed: leave the lost-surveillance notice at the 7 px mode-row size, draw it for
    // other modes, or draw it off centre.
    // REQ: OA-DSP-094
    #[test]
    fn lost_surveillance_is_drawn_large_and_centred_only_in_that_mode() {
        use oa_display::core::status_strip::{regional_operator_mode_label, RegionalOperatorMode};
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS).expect("begin scan");
        surveillance_finish(&mut s, None).expect("frame");
        let lost = regional_operator_mode_label(RegionalOperatorMode::SurveillanceLost);
        let interaction = oa_display::interaction::interaction_new();
        surveillance_present_controls_with_mode(&mut s, &interaction, lost, "")
            .expect("lost-surveillance controls");
        let row = (0..s.scope.list.texts.x.len())
            .find(|&row| text_at(&s.scope.list, row) == "SURVEILLANCE LOST")
            .expect("the large notice is drawn");
        // At least three times the 7 px mode row; centred across the 962 px frame (x = 481 px) and
        // in the scope area between the strip inset and the bottom edge.
        assert!(s.scope.list.texts.size[row] >= 21);
        assert_eq!(s.scope.list.texts.x[row], 481 * 16);
        let proj = &s.scope.view.proj;
        let middle = i32::try_from((proj.top_inset + proj.height) / 2).unwrap();
        let half = i32::from(s.scope.list.texts.size[row]) / 2;
        assert_eq!(s.scope.list.texts.y[row], (middle - half) * 16);
        assert_eq!(s.scope.list.texts.colour[row], oa_display::palette::ALERT);
        // The mode row in the strip still says it, in its own small text.
        assert!(list_texts(&s.scope.list).iter().any(|text| text == lost));
        // Another mode, or a repeat in the same mode, draws no second notice.
        let normal = regional_operator_mode_label(RegionalOperatorMode::Surveillance);
        surveillance_present_controls_with_mode(&mut s, &interaction, normal, "")
            .expect("normal controls");
        assert!(!list_texts(&s.scope.list)
            .iter()
            .any(|text| text == "SURVEILLANCE LOST"));
        surveillance_present_controls_with_mode(&mut s, &interaction, lost, "")
            .expect("lost-surveillance controls again");
        assert_eq!(
            list_texts(&s.scope.list)
                .iter()
                .filter(|text| *text == "SURVEILLANCE LOST")
                .count(),
            1
        );
    }

    fn entry(address: u32, state: MarkerState, doubt: bool, place: MsawPlace) -> MsawListEntry {
        MsawListEntry {
            address,
            state,
            doubt,
            place,
        }
    }

    // Mutation killed: drop the doubt mark or the reason from a row, or name a state wrongly.
    // REQ: OA-DSP-095
    #[test]
    fn msaw_list_rows_carry_identity_state_doubt_and_reason() {
        let mut names = CaNames::new();
        names.insert(0xAB12, callsign("UAL123"));
        let row = |address, state, doubt, place| {
            msaw_list_row(&entry(address, state, doubt, place), &names)
        };
        assert_eq!(
            row(0xAB12, MarkerState::Warning, false, MsawPlace::OnMap),
            "UAL123 WARNING"
        );
        assert_eq!(
            row(0xAB12, MarkerState::Caution, true, MsawPlace::OnMap),
            "UAL123 CAUTION?"
        );
        // No callsign: the address in hex, at least six digits.
        assert_eq!(
            row(
                0xAB13,
                MarkerState::ProtectionLost,
                false,
                MsawPlace::OffMap
            ),
            "00AB13 LOST OFF MAP"
        );
        assert_eq!(
            row(0xAB13, MarkerState::Warning, true, MsawPlace::NoPosition),
            "00AB13 WARNING? NO POSITION"
        );
    }

    // Mutation killed: leave an active alert out of the list, count the heading wrongly at the
    // row limit, list drawn cautions ahead of alerts that cannot be seen, or draw for no alerts.
    // REQ: OA-DSP-095
    #[test]
    fn msaw_list_has_every_active_alert_and_counts_those_it_cannot_fit() {
        let s = new_surveillance();
        let proj = &s.scope.view.proj;
        let new_list = || {
            oa_display::list::list_new(oa_display::list::ListCaps {
                lines: 0,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 16,
                text_bytes: 1024,
            })
            .expect("list for the MSAW list")
        };
        let mut names = CaNames::new();
        names.insert(1, callsign("AAL1"));
        let mut list = new_list();
        // One alert of each kind, caution drawn first in the input: no marker first (off the map,
        // then no position, each in input order), then the warning, then the drawn caution.
        let entries = [
            entry(1, MarkerState::Caution, false, MsawPlace::OnMap),
            entry(2, MarkerState::Warning, true, MsawPlace::OffMap),
            entry(3, MarkerState::Caution, false, MsawPlace::NoPosition),
            entry(4, MarkerState::Warning, false, MsawPlace::OnMap),
        ];
        let stats = render_msaw_list(&mut list, proj, &entries, &names).expect("four alerts fit");
        assert_eq!(
            stats,
            CaListStats {
                total: 4,
                not_listed: 0
            }
        );
        assert_eq!(
            list_texts(&list),
            [
                "LA 4",
                "000002 WARNING? OFF MAP",
                "000003 CAUTION NO POSITION",
                "000004 WARNING",
                "AAL1 CAUTION",
            ]
        );
        // Left aligned 8 px from the left edge, first row 8 px below the status band and 16 px
        // between rows, in sixteenths, in the alert colour at size 10.
        let top = i32::try_from(proj.top_inset).unwrap() + 8;
        for row in 0..5usize {
            assert_eq!(list.texts.x[row], 8 * 16);
            assert_eq!(
                list.texts.y[row],
                (top + 16 * i32::try_from(row).unwrap()) * 16
            );
            assert_eq!(list.texts.align[row], oa_display::list::ALIGN_LEFT);
            assert_eq!(list.texts.colour[row], oa_display::palette::ALERT);
            assert_eq!(list.texts.size[row], 10);
        }
        // Exactly eight fit; nine do not, and the heading counts the one left off, the drawn
        // caution that sorts last.
        for (count, expected_heading) in [(8usize, "LA 8"), (9, "LA 9 (+1 NOT LISTED)")] {
            let mut list = new_list();
            let mut many: Vec<_> = (0..count - 1)
                .map(|i| {
                    entry(
                        0x100 + i as u32,
                        MarkerState::Caution,
                        false,
                        MsawPlace::OnMap,
                    )
                })
                .collect();
            many.push(entry(
                0x900,
                MarkerState::Caution,
                false,
                MsawPlace::NoPosition,
            ));
            let stats = render_msaw_list(&mut list, proj, &many, &names).expect("rows fit");
            assert_eq!(stats.total as usize, count);
            assert_eq!(stats.not_listed as usize, count - 8);
            let shown = list_texts(&list);
            assert_eq!(shown[0], expected_heading);
            assert_eq!(shown.len(), 1 + 8);
            assert_eq!(shown[1], "000900 CAUTION NO POSITION");
            if count == 9 {
                assert_eq!(shown[8], "000106 CAUTION");
                assert!(!shown.iter().any(|row| row.contains("000107")));
            }
        }
        // No active alert: nothing at all is drawn.
        let mut list = new_list();
        assert_eq!(
            render_msaw_list(&mut list, proj, &[], &names).expect("empty list"),
            CaListStats::default()
        );
        assert!(list.texts.x.is_empty());
    }

    // Mutation killed: leave doubted connectors past the dash cap solid with no sign on the scope,
    // or count the cap off by one.
    // REQ: OA-DSP-091
    #[test]
    fn doubted_pairs_drawn_solid_past_the_dash_cap_are_counted_in_the_ca_list() {
        let (s, alert, tracks) = pair_session();
        let alert_plain = |a: &oa_ca::Alert| oa_ca::Alert { flags: 0, ..*a };
        let doubted = oa_ca::Alert {
            flags: oa_ca::AF_COAST,
            ..alert
        };
        // Expected: the first 64 doubted connectors are dashed and the rest are solid, so with 64
        // pairs there is no note, with 65 the note says 1, and with 66 it says 2.
        for (count, note) in [
            (64usize, None),
            (65, Some("CA DOUBT NOT DASHED 1")),
            (66, Some("CA DOUBT NOT DASHED 2")),
        ] {
            let alerts = vec![doubted; count];
            let mut list = oa_display::list::list_new(oa_display::list::ListCaps {
                lines: 64 * 16 + 80,
                rects: 0,
                circles: 0,
                polylines: 0,
                poly_vertices: 0,
                texts: 100,
                text_bytes: 4096,
            })
            .expect("list for the doubt note");
            let mut states = Vec::new();
            render_ca_overlay(&mut list, &s.scope.view.proj, &alerts, &tracks, &mut states)
                .expect("pairs are drawn");
            let pairs: Vec<_> = alerts.iter().copied().zip(states).collect();
            // Only doubted pairs that are drawn count; an undoubted pair never does.
            let mut mixed = pairs.clone();
            mixed.push((alert_plain(&alert), CaPairState::Drawn));
            mixed.push((doubted, CaPairState::OffMap));
            assert_eq!(
                ca_doubt_solid(&mixed).unwrap(),
                ca_doubt_solid(&pairs).unwrap()
            );
            let solid = ca_doubt_solid(&pairs).unwrap();
            assert_eq!(solid as usize, count - 64.min(count));
            render_ca_list(
                &mut list,
                &s.scope.view.proj,
                &pairs,
                &CaNames::new(),
                solid,
            )
            .expect("list is drawn");
            let texts = list_texts(&list);
            // The first row after the connector labels is the heading, then the note if any.
            let heading = texts
                .iter()
                .position(|text| text.starts_with(&format!("CA {count}")))
                .expect("heading");
            if let Some(note) = note {
                assert_eq!(texts.get(heading + 1).map(String::as_str), Some(note));
            }
            assert_eq!(
                texts.iter().any(|text| text.starts_with("CA DOUBT")),
                note.is_some()
            );
        }
    }

    /// A surveillance on a CA preset (so conflict alert reads running when nothing is wrong) with
    /// the terrain warning attached, and room for `max_tracks` tracks.
    fn loss_session(max_tracks: usize) -> Surveillance {
        let bytes = crate::runtime::test_ca_preset_bytes(1300, 300);
        let preset = oa_ca::ca_preset_parse(&bytes, "ZAU").expect("test preset parses");
        let profile = SurveillanceProfile {
            max_tracks,
            max_candidate_pairs: max_tracks * (max_tracks - 1) / 2,
            max_open_alerts: max_tracks,
            ..DEFAULT_SURVEILLANCE_PROFILE
        };
        let mut s = surveillance_new_with_profile_and_ca(
            test_model(),
            test_config(100.0),
            profile,
            Some((&preset, oa_sha256::sha256(&bytes))),
        )
        .expect("loss session");
        surveillance_enable_msaw(
            &mut s,
            crate::msaw_bridge::regional_msaw_synthetic(32).unwrap(),
            4,
        )
        .expect("terrain warning attaches before the first frame");
        s
    }

    /// Aircraft `k` flies at its own longitude, 0.5 degree (about 42 km) from the next, so no two
    /// are in conflict.
    fn loss_lon(k: u32) -> i32 {
        -870_000_000 + 5_000_000 * i32::try_from(k).unwrap()
    }

    /// One frame at `t_s` seconds in which each `(aircraft k, reports)` is reported `reports`
    /// times, stationary at 20,000 ft; returns the frame.
    fn loss_frame(s: &mut Surveillance, t_s: i64, reports: &[(u32, u32)]) -> SurveillanceFrame {
        let time = t_s * SECOND_NS;
        surveillance_begin(s, time).expect("frame begins");
        let mut sequence = u64::try_from(t_s).unwrap() * 100;
        for &(k, count) in reports {
            for _ in 0..count {
                sequence += 1;
                let event = position_with(
                    time,
                    0x0010_0000 + k,
                    sequence,
                    loss_lon(k),
                    0,
                    Some(20_000),
                );
                surveillance_event(s, &event).expect("report is staged");
            }
        }
        surveillance_finish(s, None).expect("frame finishes")
    }

    fn net_now(s: &Surveillance, net: NetId, t_s: i64) -> oa_safety::net::NetState {
        oa_safety::net::net_status(&s.states, &s.inhibits, net, t_s * SECOND_NS).state
    }

    fn missing_input(count: u32) -> oa_safety::net::NetState {
        oa_safety::net::NetState::Degraded {
            reason: Reason::InputMissing,
            area: oa_safety::net::Area::Whole,
            count,
        }
    }

    /// The colour the status strip drew `text` in, or `None` when it is not drawn.
    fn drawn_colour(s: &Surveillance, text: &str) -> Option<u8> {
        surveillance_text_colour(s, text)
    }

    // Derivation: the tracker table holds 2 tracks, so aircraft 0 and 1 take both slots and each
    // report of aircraft 2, 3 or 4 is refused for capacity. Zero refused: nothing is counted, no
    // notice, both nets read running. One aircraft reporting twice in the frame: 2 events but 1
    // distinct aircraft, so the strip says 1. Three aircraft (one twice): 4 events, 3 distinct.
    // Both nets read degraded for missing input with that count; the next clean frame reads
    // running again and the notice is gone, so the degrade is for that frame only.
    // REQ: OA-REG-037, OA-DSP-096
    #[test]
    fn aircraft_the_tracker_refused_are_counted_distinct_on_the_strip_and_degrade_both_nets() {
        use oa_safety::net::NetState;
        for (refused, events, distinct) in [
            (&[][..], 0u64, 0u32),
            (&[(2, 2)][..], 2, 1),
            (&[(2, 2), (3, 1), (4, 1)][..], 4, 3),
        ] {
            let mut s = loss_session(2);
            let mut reports = vec![(0, 1), (1, 1)];
            reports.extend_from_slice(refused);
            loss_frame(&mut s, 1, &reports);
            let frame = loss_frame(&mut s, 2, &reports);
            let notice = format!("TRACKS NOT SHOWN {distinct}");
            assert_eq!(frame.tracker_stats_delta.capacity_refused, events);
            assert_eq!(frame.track_loss.tracks_not_shown, distinct);
            assert_eq!(frame.track_loss.basis, NotShownBasis::Distinct);
            assert_eq!(frame.tracks.len(), 2, "the two tracked aircraft stay shown");
            if distinct == 0 {
                assert_eq!(drawn_colour(&s, &notice), None);
                assert!(!rendered_texts(&s)
                    .iter()
                    .any(|text| text.starts_with("TRACKS NOT SHOWN")));
                for net in [NetId::ConflictAlert, NetId::Msaw] {
                    assert_eq!(net_now(&s, net, 2), NetState::Running, "{net:?} at 0");
                }
            } else {
                assert_eq!(
                    drawn_colour(&s, &notice),
                    Some(oa_display::palette::ALERT),
                    "one notice, in the alert colour"
                );
                assert!(frame.warnings.contains(&notice));
                for net in [NetId::ConflictAlert, NetId::Msaw] {
                    assert_eq!(net_now(&s, net, 2), missing_input(distinct), "{net:?}");
                }
            }
            let clean = loss_frame(&mut s, 3, &[(0, 1), (1, 1)]);
            assert_eq!(clean.track_loss.tracks_not_shown, 0);
            assert_eq!(
                drawn_colour(&s, &notice),
                None,
                "the notice lasts one frame"
            );
            for net in [NetId::ConflictAlert, NetId::Msaw] {
                assert_eq!(net_now(&s, net, 3), NetState::Running, "{net:?} after");
            }
        }
    }

    // Derivation: the tracker table holds 2 tracks, aircraft 0 and 1 hold them, and aircraft 2 is
    // refused in each of frames 1 to 4 (one event per frame). The strip must say `TRACKS NOT SHOWN 1`
    // in every one of them, not once, with the count of that frame (1 refusal, not a running total);
    // the first frame without a refusal has no notice.
    // REQ: OA-TRK-015, OA-REG-037
    #[test]
    fn a_full_table_shows_the_notice_in_every_frame_that_has_a_refusal() {
        let mut s = loss_session(2);
        for t_s in 1..=4 {
            let frame = loss_frame(&mut s, t_s, &[(0, 1), (1, 1), (2, 1)]);
            assert_eq!(frame.tracker_stats_delta.capacity_refused, 1, "frame {t_s}");
            assert_eq!(frame.track_loss.tracks_not_shown, 1, "frame {t_s}");
            assert!(
                drawn_colour(&s, "TRACKS NOT SHOWN 1").is_some(),
                "notice at frame {t_s}"
            );
        }
        let clean = loss_frame(&mut s, 5, &[(0, 1), (1, 1)]);
        assert_eq!(clean.track_loss.tracks_not_shown, 0);
        assert_eq!(drawn_colour(&s, "TRACKS NOT SHOWN 1"), None);
    }

    // Derivation: aircraft 0 and 1 confirm in frames 1 and 2 and have rows in frame 3. With the
    // frame-time row of aircraft 0 lost (the fault the cross-check is for) a live confirmed track
    // has no row: 1 counted, 0 events behind it, so the notice reads 1 and both nets read degraded
    // for missing input with count 1. With both rows lost the count is 2. The frames either side
    // lose nothing and read running with no notice.
    // REQ: OA-REG-038
    #[test]
    fn a_live_track_without_a_row_is_counted_and_degrades_the_nets_for_that_frame_only() {
        use oa_safety::net::NetState;
        let mut s = loss_session(4);
        loss_frame(&mut s, 1, &[(0, 1), (1, 1)]);
        let before = loss_frame(&mut s, 2, &[(0, 1), (1, 1)]);
        assert_eq!(before.track_loss.live_without_row, 0);
        assert_eq!(net_now(&s, NetId::ConflictAlert, 2), NetState::Running);
        for (hidden, t_s) in [(vec![0x0010_0000], 3), (vec![0x0010_0000, 0x0010_0001], 4)] {
            let count = u32::try_from(hidden.len()).unwrap();
            s.test_hidden_rows = hidden;
            let frame = loss_frame(&mut s, t_s, &[(0, 1), (1, 1)]);
            s.test_hidden_rows.clear();
            assert_eq!(frame.track_loss.live_without_row, count);
            assert_eq!(frame.track_loss.tracks_not_shown, count);
            assert_eq!(frame.tracker_stats_delta.capacity_refused, 0);
            assert_eq!(frame.tracks.len(), usize::try_from(2 - count).unwrap());
            assert!(drawn_colour(&s, &format!("TRACKS NOT SHOWN {count}")).is_some());
            for net in [NetId::ConflictAlert, NetId::Msaw] {
                assert_eq!(net_now(&s, net, t_s), missing_input(count), "{net:?}");
            }
        }
        let after = loss_frame(&mut s, 5, &[(0, 1), (1, 1)]);
        assert_eq!(after.track_loss.live_without_row, 0);
        assert_eq!(after.tracks.len(), 2);
        assert!(!rendered_texts(&s)
            .iter()
            .any(|text| text.starts_with("TRACKS NOT SHOWN")));
        for net in [NetId::ConflictAlert, NetId::Msaw] {
            assert_eq!(net_now(&s, net, 5), NetState::Running, "{net:?}");
        }
    }

    /// Suppresses the conflict alert of aircraft 0 and 1 (which starts at 2 s) until 100 s.
    fn suppress_pair(s: &mut Surveillance) {
        let mut policy = oa_safety::inhibit::inhibit_config_none();
        policy.max_alert_suppression_ns = Some(100 * SECOND_NS);
        oa_safety::inhibit::pair_suppress_create(
            &mut s.inhibits,
            &policy,
            &oa_safety::inhibit::PairSuppressRequest {
                addr_a: 0x0010_0000,
                addr_b: 0x0010_0001,
                alert_start_ns: 2 * SECOND_NS,
                start_ns: 2 * SECOND_NS,
                end_ns: 100 * SECOND_NS,
                text: oa_safety::inhibit::AlertControlText {
                    reason: "SECTOR COORDINATION",
                    author: "SUP A",
                },
            },
            2 * SECOND_NS,
        )
        .expect("pair control is admitted before the scan");
    }

    /// Aircraft 0 and 1 report at 1 s and 2 s; aircraft 1 alone reports every second to
    /// `last_s`. Aircraft 0 is `apart` or on top of aircraft 1 (an open conflict alert). Returns
    /// the frames and the text the strip showed in each.
    fn drop_scenario(
        apart: bool,
        suppressed: bool,
        last_s: i64,
    ) -> (Surveillance, Vec<(SurveillanceFrame, Vec<String>)>) {
        let mut s = loss_session(4);
        let mut out = Vec::new();
        for t_s in 1..=last_s {
            let time = t_s * SECOND_NS;
            surveillance_begin(&mut s, time).unwrap();
            if suppressed && t_s == 2 {
                suppress_pair(&mut s);
            }
            for k in if t_s <= 2 { vec![0, 1] } else { vec![1] } {
                let lon = if k == 0 && !apart {
                    loss_lon(1)
                } else {
                    loss_lon(k)
                };
                let mut event = position_with(
                    time,
                    0x0010_0000 + k,
                    u64::try_from(t_s).unwrap() * 10 + u64::from(k),
                    lon,
                    0,
                    Some(20_000),
                );
                if let (0, EventKind::Position { track_callsign, .. }) = (k, &mut event.kind) {
                    *track_callsign = Some(*b"UAL123\0\0");
                }
                surveillance_event(&mut s, &event).unwrap();
            }
            let frame = surveillance_finish(&mut s, None).unwrap();
            out.push((frame, rendered_texts(&s)));
        }
        (s, out)
    }

    // Derivation: aircraft 0 last reports at 2 s. The tracker drops a track whose age is over
    // DROP_AFTER_NS = 60 s (oa-track-core params.rs), so at 62 s the age is exactly 60 s and the
    // track lives, and at 63 s the age is 61 s and it is dropped: frame 63 counts 1 dropped track.
    // Aircraft 0 sat on aircraft 1 at the same altitude, so frame 62 held a conflict alert on it:
    // the drop at 63 s is an alerting track lost, named by its callsign. The strip shows it while
    // its age (frame time minus 63 s) is at most 10 s: at 72 s (9 s), 73 s (10 s, the limit) it is
    // shown and at 74 s (11 s) it is gone. The drop is no degrade: both nets read running.
    // REQ: OA-REG-039, OA-DSP-097
    #[test]
    fn a_dropped_track_in_an_open_alert_shows_on_the_strip_for_ten_seconds() {
        let (s, frames) = drop_scenario(false, false, 74);
        let at = |t_s: i64| &frames[usize::try_from(t_s - 1).unwrap()];
        assert!(
            !at(62).0.ca_open.is_empty(),
            "the pair is in conflict before the drop"
        );
        assert_eq!(
            at(62).0.track_loss.tracks_dropped,
            0,
            "age 60 s is not over the limit"
        );
        let notice = "ALERT TRACK LOST UAL123";
        for (t_s, shown) in [(62, false), (63, true), (72, true), (73, true), (74, false)] {
            let (frame, texts) = at(t_s);
            assert_eq!(
                frame.track_loss.alert_track_lost.len(),
                usize::from(shown),
                "{t_s} s"
            );
            assert_eq!(texts.iter().any(|text| text == notice), shown, "{t_s} s");
            assert_eq!(
                frame.track_loss.tracks_not_shown, 0,
                "a drop is not a missing track"
            );
        }
        let dropped = &at(63).0;
        assert_eq!(dropped.track_loss.tracks_dropped, 1);
        assert_eq!(dropped.track_loss.alerting_track_dropped, 1);
        assert_eq!(
            dropped.tracker_stats_delta.ended[usize::from(oa_track::END_DROPPED)],
            1
        );
        for t_s in 64..=74 {
            assert_eq!(at(t_s).0.track_loss.tracks_dropped, 0, "{t_s} s");
            assert_eq!(at(t_s).0.track_loss.alerting_track_dropped, 0, "{t_s} s");
        }
        for net in [NetId::ConflictAlert, NetId::Msaw] {
            assert_eq!(
                net_now(&s, net, 74),
                oa_safety::net::NetState::Running,
                "{net:?}"
            );
        }
        // The notice is drawn in the alert colour at the frame where it is shown.
        let shown = drop_scenario(false, false, 63).0;
        assert_eq!(
            drawn_colour(&shown, notice),
            Some(oa_display::palette::ALERT)
        );
        for net in [NetId::ConflictAlert, NetId::Msaw] {
            assert_eq!(
                net_now(&shown, net, 63),
                oa_safety::net::NetState::Running,
                "{net:?}"
            );
        }
    }

    // Derivation: the same pair, with its conflict alert suppressed (acknowledged) from 2 s: the
    // alert is open in the conflict-alert state but not presented, so the frame's `ca_open` is
    // empty at 62 s. It is still a conflict, so dropping aircraft 0 at 63 s is an alerting track
    // lost: 1 counted, shown by its callsign, and gone again at 74 s (age 11 s).
    // REQ: OA-REG-039
    #[test]
    fn a_dropped_track_in_a_suppressed_alert_still_counts_and_shows() {
        let (_s, frames) = drop_scenario(false, true, 74);
        assert!(
            frames[61].0.ca_open.is_empty(),
            "the suppressed alert is not presented"
        );
        assert_eq!(frames[62].0.track_loss.tracks_dropped, 1);
        assert_eq!(frames[62].0.track_loss.alerting_track_dropped, 1);
        assert!(frames[62]
            .1
            .iter()
            .any(|text| text == "ALERT TRACK LOST UAL123"));
        assert!(!frames[73]
            .1
            .iter()
            .any(|text| text.starts_with("ALERT TRACK LOST")));
    }

    // Derivation: the same drop of aircraft 0 at 63 s, with aircraft 0 40 km from aircraft 1 and in
    // no alert at 62 s. It is counted (1 dropped) and is not an alerting loss: no alerting count,
    // nothing on the strip at any frame, and both nets read running through it.
    // REQ: OA-REG-039
    #[test]
    fn a_dropped_track_in_no_alert_is_counted_and_shows_nothing() {
        let (s, frames) = drop_scenario(true, false, 74);
        assert!(frames[61].0.ca_open.is_empty(), "no alert before the drop");
        let dropped = &frames[62].0;
        assert_eq!(dropped.track_loss.tracks_dropped, 1);
        assert_eq!(dropped.track_loss.alerting_track_dropped, 0);
        for (frame, texts) in &frames {
            assert!(frame.track_loss.alert_track_lost.is_empty());
            assert!(!texts
                .iter()
                .any(|text| text.starts_with("ALERT TRACK LOST")));
        }
        for net in [NetId::ConflictAlert, NetId::Msaw] {
            assert_eq!(
                net_now(&s, net, 74),
                oa_safety::net::NetState::Running,
                "{net:?}"
            );
        }
    }

    // Derivation: with the input log stopped, its line leads the track-loss row. When the row is
    // too full for every notice, the others give way, last first; the alert-track-lost line and the
    // log line stay. Here all five joined are 19 + 33 + 27 + 24 + 31 plus four separators = 146
    // characters, over the 119 the row holds: the declutter notice gives way, leaving 19 + 33 + 27
    // + 24 plus three separators = 112 characters in the alert colour, nothing drawn past the row.
    // REQ: OA-DSP-096
    #[test]
    fn a_stopped_input_log_has_a_line_and_never_displaces_the_alert_track_lost_line() {
        let mut s = loss_session(4);
        loss_frame(&mut s, 1, &[(0, 1)]);
        s.notice_log_stopped = Some(7);
        s.notice_refused_inputs = Some("REFUSED ABCDEF12 BAD GEOMETRY +90".to_owned());
        s.notice_tracks_not_shown = u32::MAX;
        s.data_blocks_decluttered = 1_048_576;
        s.notice_lost_tracks = vec![
            LostAlertTrack {
                address: 1,
                label: "UAL1".to_owned(),
                lost_ns: SECOND_NS,
            },
            LostAlertTrack {
                address: 2,
                label: "UAL2".to_owned(),
                lost_ns: SECOND_NS,
            },
            LostAlertTrack {
                address: 3,
                label: "UAL3".to_owned(),
                lost_ns: SECOND_NS,
            },
        ];
        let lost = alert_track_lost_text(&s.notice_lost_tracks).unwrap();
        append_data_block_notice(&mut s).expect("the notices fit their row");
        let rows = surveillance_text_rows(&s).unwrap();
        let row: Vec<_> = rows
            .iter()
            .filter(|row| row.text.starts_with("INPUT LOG STOPPED 7"))
            .collect();
        assert_eq!(row.len(), 1);
        let text = &row[0].text;
        assert_eq!(
            text,
            &format!("INPUT LOG STOPPED 7 | REFUSED ABCDEF12 BAD GEOMETRY +90 | TRACKS NOT SHOWN 4294967295 | {lost}")
        );
        assert_eq!(text.len(), 19 + 33 + 27 + 24 + 9);
        assert!(text.len() <= 119);
        assert_eq!(drawn_colour(&s, text), Some(oa_display::palette::ALERT));
        // Display only: the frame's warnings, which its state digest covers, do not carry it.
        let warnings = surveillance_current_warnings(&s).unwrap();
        assert!(warnings.iter().all(|w| !w.contains("INPUT LOG")));
        // Healthy: no line, no row, and the row text is what it always was.
        s.notice_log_stopped = None;
        assert_eq!(log_stopped_text(0), "INPUT LOG STOPPED 0");
        let (_, loss) = strip_notice_parts(&s).unwrap();
        assert!(loss.iter().all(|part| !part.contains("INPUT LOG")));
    }

    // Derivation: the alert-end line is "ALERT END NOT AUDITED " and the count (22 + 1 = 23
    // characters for one digit); beside the log-stopped line (19 characters for one digit) it
    // follows it after " | " (19 + 3 + 23 = 45); alone it is the row; a row of 30 keeps the lines
    // and drops the other notice.
    // REQ: OA-DSP-096, OA-CA-061
    #[test]
    fn the_alert_end_line_joins_the_log_line_and_leaves_the_row_alone_otherwise() {
        let s = loss_session(4);
        assert_eq!(alert_end_not_audited_text(3), "ALERT END NOT AUDITED 3");
        let other = vec!["TRACKS NOT SHOWN 9".to_owned()];
        assert_eq!(
            loss_row_with_lead_lines(&s, &[], Some(7), 2, 119),
            "INPUT LOG STOPPED 7 | ALERT END NOT AUDITED 2"
        );
        assert_eq!(
            loss_row_with_lead_lines(&s, &other, None, 3, 119),
            "ALERT END NOT AUDITED 3 | TRACKS NOT SHOWN 9"
        );
        assert_eq!(
            loss_row_with_lead_lines(&s, &other, None, 3, 30),
            "ALERT END NOT AUDITED 3"
        );
        assert_eq!(
            loss_row_with_lead_lines(&s, &other, Some(7), 0, 119),
            "INPUT LOG STOPPED 7 | TRACKS NOT SHOWN 9"
        );
    }

    // Derivation: one lost alerting track "UAL1" reads "ALERT TRACK LOST UAL1" (21 characters);
    // with the two lead lines the row is 45 + 3 + 21 = 69. At 69 it is whole, lead lines first. At
    // 68 the lost alert goes first and the last character cut is the alert-end count. At 21 only
    // the lost alert is left.
    // REQ: OA-DSP-096, OA-CA-061
    #[test]
    fn a_row_too_long_keeps_the_lost_alert_and_cuts_the_log_lines() {
        let mut s = loss_session(4);
        s.notice_lost_tracks = vec![LostAlertTrack {
            address: 1,
            label: "UAL1".to_owned(),
            lost_ns: SECOND_NS,
        }];
        let lost = alert_track_lost_text(&s.notice_lost_tracks).unwrap();
        assert_eq!(lost, "ALERT TRACK LOST UAL1");
        let loss = vec![lost, "TRACKS NOT SHOWN 9".to_owned()];
        let row = |max| loss_row_with_lead_lines(&s, &loss, Some(7), 2, max);
        assert_eq!(
            row(69),
            "INPUT LOG STOPPED 7 | ALERT END NOT AUDITED 2 | ALERT TRACK LOST UAL1"
        );
        assert_eq!(
            row(68),
            "ALERT TRACK LOST UAL1 | INPUT LOG STOPPED 7 | ALERT END NOT AUDITED "
        );
        assert_eq!(row(21), "ALERT TRACK LOST UAL1");
    }

    // Derivation: 12 tracks marked ISR are one part, "ISR 12", of the track-loss row, in the alert
    // colour and in the warnings; the count stops at 999999; a frame with none marked draws no
    // such part. The order is fixed: the stop lines (INPUT LOG STOPPED, ALERT END NOT AUDITED),
    // then ISR, then the route, ALT, hold, CRDA and code lines and the rest. Each way the row is
    // made (plain, with stop lines, with a routed line, with ALT or RTE raised) gives that exact
    // prefix, also when the row is full and the others give way; the ISR part is never cut.
    // REQ: OA-DSP-140
    #[test]
    fn the_isr_count_follows_the_stop_lines_and_leads_the_rest_on_every_path() {
        use oa_display::core::text::text_str;
        assert_eq!(text_str(&isr_text(12)), "ISR 12");
        assert_eq!(text_str(&isr_text(999_999)), "ISR 999999");
        assert_eq!(text_str(&isr_text(1_000_000)), "ISR 999999+");
        assert_eq!(text_str(&isr_text(u32::MAX)), "ISR 999999+");
        let session = |isr: u32| {
            let mut s = loss_session(4);
            loss_frame(&mut s, 1, &[(0, 1)]);
            s.notice_isr = isr;
            s.notice_tracks_not_shown = 3;
            s.notice_lost_tracks = vec![LostAlertTrack {
                address: 1,
                label: "UAL1".to_owned(),
                lost_ns: SECOND_NS,
            }];
            s.data_blocks_decluttered = 5;
            s
        };
        let row_of = |s: &Surveillance| {
            let rows = surveillance_text_rows(s).unwrap();
            let hits: Vec<String> = rows
                .iter()
                .filter(|row| row.text.contains("ISR"))
                .map(|row| row.text.clone())
                .collect();
            assert_eq!(hits.len(), 1, "{hits:?}");
            hits[0].clone()
        };
        let max = {
            let s = session(0);
            regional_status_plan_for(&s.sizes)
                .unwrap()
                .row(oa_display::core::status_strip::StatusStripRow::TrackLoss)
                .unwrap()
                .max_chars()
        };
        // None marked: no part. One part alone.
        let mut s = session(0);
        append_data_block_notice_with(&mut s, 0).expect("no isr");
        assert!(surveillance_text_rows(&s)
            .unwrap()
            .iter()
            .all(|row| !row.text.contains("ISR")));
        let mut s = loss_session(4);
        loss_frame(&mut s, 1, &[(0, 1)]);
        s.notice_isr = 12;
        append_data_block_notice_with(&mut s, 0).expect("fits");
        assert_eq!(row_of(&s), "ISR 12");
        assert_eq!(drawn_colour(&s, "ISR 12"), Some(oa_display::palette::ALERT));
        assert!(surveillance_current_warnings(&s)
            .unwrap()
            .iter()
            .any(|w| w == "ISR 12"));
        // Plain row with the other notices: ISR first, the others after it.
        let mut s = session(12);
        append_data_block_notice_with(&mut s, 0).unwrap();
        let text = row_of(&s);
        assert!(
            text.starts_with("ISR 12 | TRACKS NOT SHOWN 3 | ALERT TRACK LOST UAL1"),
            "{text}"
        );
        // Full: the others give way, the ISR part and the lost alert stay.
        let mut s = session(999_999);
        s.notice_refused_inputs = Some("INPUTS REFUSED ".repeat(5));
        append_data_block_notice_with(&mut s, 0).unwrap();
        let text = row_of(&s);
        assert!(text.len() <= max, "{text}");
        assert!(text.starts_with("ISR 999999 | "), "{text}");
        // The stop lines, then ISR, with or without a full row.
        for refused in [None, Some("INPUTS REFUSED ".repeat(5))] {
            let mut s = session(999_999);
            s.notice_refused_inputs = refused;
            s.notice_log_stopped = Some(7);
            append_data_block_notice_with(&mut s, 2).unwrap();
            let text = row_of(&s);
            assert!(
                text.starts_with("INPUT LOG STOPPED 7 | ALERT END NOT AUDITED 2 | ISR 999999 | "),
                "{text}"
            );
            assert!(text.len() <= max, "{text}");
            let mut s = session(12);
            s.notice_log_stopped = Some(7);
            append_data_block_notice_with(&mut s, 0).unwrap();
            assert!(row_of(&s).starts_with("INPUT LOG STOPPED 7 | ISR 12 | "));
        }
        // The routed path: route lines that may give way never come before ISR.
        let mut s = session(12);
        s.notice_route = Some(crate::route_conform::RouteStatus {
            raised: Vec::new(),
            changed: vec!["DAL22".to_owned()],
            put_off: 4,
        });
        append_data_block_notice_with(&mut s, 0).unwrap();
        let text = row_of(&s);
        assert!(text.starts_with("ISR 12 | "), "{text}");
        assert!(text.contains("ROUTE CHECK 4 PUT OFF"), "{text}");
        // ALT or RTE raised (the fitted row) and the holds notice: the stop lines, ISR, then them.
        let mut s = session(12);
        s.notice_alt = vec!["UAL1".to_owned(), "DAL22".to_owned()];
        s.notice_route = Some(crate::route_conform::RouteStatus {
            raised: vec!["SWA3".to_owned()],
            changed: Vec::new(),
            put_off: 0,
        });
        s.notice_log_stopped = Some(7);
        append_data_block_notice_with(&mut s, 0).unwrap();
        assert!(
            row_of(&s).starts_with("INPUT LOG STOPPED 7 | ISR 12 | ALT UAL1 DAL22 | RTE SWA3 | "),
            "{}",
            row_of(&s)
        );
        let mut s = session(12);
        s.notice_alt = vec!["UAL1".to_owned()];
        append_data_block_notice_with(&mut s, 0).unwrap();
        assert!(
            row_of(&s).starts_with("ISR 12 | ALT UAL1 | "),
            "{}",
            row_of(&s)
        );
        // Too full for anything but the parts that stay: the cut falls on the others, not on ISR.
        let mut s = session(999_999);
        s.notice_alt = vec!["UAL1".to_owned(); 3];
        s.notice_refused_inputs = Some("INPUTS REFUSED ".repeat(8));
        append_data_block_notice_with(&mut s, 0).unwrap();
        let text = row_of(&s);
        assert!(text.len() <= max, "{text}");
        assert!(text.contains("ISR 999999"), "{text}");
    }

    // A transaction checkpoint of the session carries the radar record with the room it had, the
    // count of plots it had no room for and the frame's ISR count, and the copy goes on as the
    // original does.
    // REQ: OA-CA-070
    #[test]
    fn a_checkpoint_of_the_session_carries_the_radar_record() {
        let mut s = loss_session(4);
        let plots: Vec<crate::radar_input::RadarReport> = (1..=6)
            .map(|a| crate::radar_input::RadarReport {
                address: a,
                sensor: 0,
                receipt_ns: 10 * SECOND_NS,
            })
            .collect();
        surveillance_set_radar(&mut s, None, &plots, &[], 10 * SECOND_NS);
        assert_eq!(surveillance_radar_unrecorded(&s), 2);
        s.notice_isr = 3;
        let mut copy = checkpoint_clone(&s).expect("checkpoint");
        assert_eq!(copy.separation.snapshot(), s.separation.snapshot());
        assert_eq!(copy.separation.room(), s.separation.room());
        assert_eq!(surveillance_radar_unrecorded(&copy), 2);
        assert_eq!(copy.notice_isr, 3);
        // The same input to both: the same record and the same count.
        let more = [crate::radar_input::RadarReport {
            address: 2,
            sensor: 0,
            receipt_ns: 11 * SECOND_NS,
        }];
        surveillance_set_radar(&mut s, None, &more, &[], 11 * SECOND_NS);
        surveillance_set_radar(&mut copy, None, &more, &[], 11 * SECOND_NS);
        assert_eq!(copy.separation.snapshot(), s.separation.snapshot());
        assert_eq!(copy.separation.room(), s.separation.room());
        // One frame through classification on both: the same frame, marks, counts and record.
        let (fa, fb) = (
            loss_frame(&mut s, 12, &[(0, 1)]),
            loss_frame(&mut copy, 12, &[(0, 1)]),
        );
        assert_eq!(fa.frame_sha256, fb.frame_sha256);
        assert_eq!(s.separation.isr_tracks(), copy.separation.isr_tracks());
        assert_eq!(s.separation.snapshot(), copy.separation.snapshot());
        assert_eq!(s.notice_isr, copy.notice_isr);
    }

    // Derivation: with 2 data blocks not placed, 5 shortened, 3 tracks not shown and one lost
    // alerting track "UAL1", the strip draws the data-block notice (24 characters) on its row and
    // the other three joined by " | " (18 + 3 + 21 + 3 + 25 = 70 characters) once, on the
    // track-loss row below it, in the alert colour, 14 pixels lower (anchors 228 and 242); each
    // part is also in the warnings, and no two drawn rows overlap.
    // REQ: OA-DSP-096, OA-DSP-097, OA-DSP-085
    #[test]
    fn the_strip_notices_go_to_their_own_rows() {
        let mut s = loss_session(4);
        loss_frame(&mut s, 1, &[(0, 1)]);
        s.data_blocks_not_placed = 2;
        s.data_blocks_decluttered = 5;
        s.notice_tracks_not_shown = 3;
        s.notice_lost_tracks = vec![LostAlertTrack {
            address: 1,
            label: "UAL1".to_owned(),
            lost_ns: SECOND_NS,
        }];
        append_data_block_notice(&mut s).expect("the notices fit their rows");
        let joined = "TRACKS NOT SHOWN 3 | ALERT TRACK LOST UAL1 | DATA BLOCK +5 DECLUTTERED";
        assert_eq!(joined.len(), 70);
        let rows = surveillance_text_rows(&s).unwrap();
        let top_of = |text: &str| {
            let hits: Vec<_> = rows.iter().filter(|row| row.text == text).collect();
            assert_eq!(hits.len(), 1, "{text} drawn once");
            hits[0].bounds.y0
        };
        assert_eq!(top_of("DATA BLOCK +2 NOT PLACED"), 226);
        assert_eq!(top_of(joined), 240);
        assert_eq!(drawn_colour(&s, joined), Some(oa_display::palette::ALERT));
        let warnings = surveillance_current_warnings(&s).unwrap();
        assert!(warnings.iter().any(|w| w == "DATA BLOCK +2 NOT PLACED"));
        for part in joined.split(" | ") {
            assert!(warnings.iter().any(|warning| warning == part), "{part}");
        }
        for (i, a) in rows.iter().enumerate() {
            for b in &rows[i + 1..] {
                if same_furniture_pitch(&s, a, b) {
                    continue;
                }
                let apart = a.bounds.x1 <= b.bounds.x0
                    || b.bounds.x1 <= a.bounds.x0
                    || a.bounds.y1 <= b.bounds.y0
                    || b.bounds.y1 <= a.bounds.y0;
                assert!(apart, "{:?} overlaps {:?}", a.text, b.text);
            }
        }
    }
    // ---- Data block levels: what the placer keeps, shortens and leaves at the symbol. ----

    use oa_display::core::list::{list_new, push_text, ListCaps};
    use oa_display::core::project::projection_new;
    use oa_display::core::traffic::{
        block_spans_new, build_traffic_spans, caps_add, targets_new, targets_push, traffic_caps,
        Target, TargetSet, TrafficBlockDetail, TrafficBlockPolicy, IDENT_OBSERVED, NO_ALT,
        NO_IDENT, NO_REACQ, NO_U16, NO_VRATE, T_LOW_QUALITY,
    };

    /// The target of the block tests: UAL1 at 27 000 ft, 42 kt over ten, a known level rate and
    /// radius, Mode A 1200 seen 3 s ago.
    fn block_target(flags: u16) -> Target {
        Target {
            lat_e7: 410_000_000,
            lon_e7: -870_000_000,
            alt_ft: 27_000,
            addr: 0x123456,
            ident: 0o1200,
            ident_age_s: 3,
            ident_state: IDENT_OBSERVED,
            r95_m: 500.0,
            trail: [(0, 0); oa_display::core::traffic::MAX_TRAIL],
            callsign: *b"UAL1\0\0\0\0",
            track_ddeg: NO_U16,
            gs_dkt: 4_200,
            reacq_age_s: NO_REACQ,
            meas_age_s: 0,
            flags,
            vrate_fpm: 0,
            trail_len: 0,
        }
    }

    fn block_projection() -> Projection {
        projection_new(410_000_000, -870_000_000, 180.0, 800, 600, 104)
            .expect("synthetic 180 NM view")
    }

    /// `target` drawn by the real renderer at `detail`; the list, its target set and the block
    /// groups found in the list.
    fn drawn_block(
        target: Target,
        detail: TrafficBlockDetail,
    ) -> (DisplayList, TargetSet, Vec<BlockGroup>) {
        let mut set = targets_new(1).expect("one target slot");
        targets_push(&mut set, &target).expect("well-formed target");
        let policy = [TrafficBlockPolicy {
            address: target.addr,
            detail,
            flight_callsign: (detail == TrafficBlockDetail::Full).then_some(target.callsign),
            ground: TrafficGround::Airborne,
            flight_plan_in_doubt: false,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        }];
        let mut list =
            list_new(traffic_caps(1, &NO_MARK).expect("traffic capacity")).expect("bounded list");
        let mut spans = block_spans_new(1);
        build_traffic_spans(
            &mut list,
            &block_projection(),
            &oa_geo::wgs84(),
            &set,
            &NO_MARK,
            Some(&policy),
            &mut spans,
        )
        .expect("traffic render");
        let groups = collect_block_groups(
            &list,
            &block_projection(),
            &targets_columns(&set),
            &if detail == TrafficBlockDetail::SymbolOnly && !doubt_tags_present(target.flags) {
                vec![target.addr]
            } else {
                vec![]
            },
            &spans,
        )
        .expect("block groups");
        (list, set, groups)
    }

    fn block_rows(list: &DisplayList) -> Vec<&str> {
        (0..list.texts.x.len())
            .map(|row| text_at(list, row))
            .collect()
    }

    /// A column of targets one block pitch (14 px) apart, each with the given policy detail and
    /// flags, drawn by the real renderer; the list, the set and the recorded spans.
    fn stacked_column(
        column: &[(TrafficBlockDetail, u16)],
    ) -> (
        DisplayList,
        TargetSet,
        oa_display::core::traffic::BlockSpans,
    ) {
        let projection = block_projection();
        let top = block_target(0);
        let top_centre = project(&projection, top.lat_e7, top.lon_e7).expect("on the map");
        let mut set = targets_new(column.len()).expect("target slots");
        let mut policy = Vec::new();
        for (k, &(detail, flags)) in column.iter().enumerate() {
            // The latitude whose symbol is exactly `k` pitches below the first, in its column.
            let lat = (0..400_000)
                .map(|step| top.lat_e7 - step * 250)
                .find(|&lat| {
                    project(&projection, lat, top.lon_e7)
                        .is_some_and(|c| c == (top_centre.0, top_centre.1 + 14 * 16 * k as i32))
                })
                .expect("a latitude on the pitch");
            let target = Target {
                lat_e7: lat,
                addr: 0x100 + k as u32,
                alt_ft: if detail == TrafficBlockDetail::SymbolOnly {
                    NO_ALT
                } else {
                    27_000
                },
                ..block_target(flags)
            };
            targets_push(&mut set, &target).expect("well-formed target");
            policy.push(TrafficBlockPolicy {
                address: target.addr,
                detail,
                flight_callsign: (detail == TrafficBlockDetail::Full).then_some(target.callsign),
                ground: TrafficGround::Airborne,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            });
        }
        let mut list = list_new(traffic_caps(column.len(), &NO_MARK).expect("capacity"))
            .expect("bounded list");
        let mut spans = block_spans_new(column.len());
        build_traffic_spans(
            &mut list,
            &projection,
            &oa_geo::wgs84(),
            &set,
            &NO_MARK,
            Some(&policy),
            &mut spans,
        )
        .expect("traffic render");
        (list, set, spans)
    }

    // A recorded span that points at rows which are not data-block text is an error, not a block.
    // REQ: OA-REG-019, OA-DSP-100
    #[test]
    fn a_span_over_rows_that_are_not_block_text_is_refused() {
        let projection = block_projection();
        let (mut list, set, spans) = stacked_column(&[(TrafficBlockDetail::AltitudeOnly, 0)]);
        let (start, rows) = block_span(&spans, 0).expect("a block");
        let columns = targets_columns(&set);
        assert!(collect_block_groups(&list, &projection, &columns, &[], &spans).is_ok());
        // Within the list, but not block text.
        list.texts.layer[start] = LAYER_EMERGENCY;
        assert!(collect_block_groups(&list, &projection, &columns, &[], &spans).is_err());
        list.texts.layer[start] = LAYER_BLOCK;
        // Past the end of the list.
        let past = oa_display::core::traffic::block_spans_from_rows(&[(list.texts.x.len(), rows)]);
        assert!(collect_block_groups(&list, &projection, &columns, &[], &past).is_err());
    }

    /// The policy of an airborne target with no assigned altitude and no owner.
    fn airborne_policy(target: &Target, detail: TrafficBlockDetail) -> TrafficBlockPolicy {
        TrafficBlockPolicy {
            address: target.addr,
            detail,
            flight_callsign: (detail == TrafficBlockDetail::Full).then_some(target.callsign),
            ground: TrafficGround::Airborne,
            flight_plan_in_doubt: false,
            assigned_ft: None,
            interim_ft: None,
            owner_unit: None,
        }
    }

    // Random scenes of targets on a grid whose cells are one block pitch (14 px) tall: many
    // stacked pairs and triples with every mix of row counts. Every displayed target gets exactly
    // its own rows, at its own position, and the layout pass never refuses the frame.
    // REQ: OA-REG-019, OA-DSP-100
    #[test]
    fn random_stacked_columns_give_every_target_its_own_rows() {
        let projection = block_projection();
        let top = block_target(0);
        let origin = project(&projection, top.lat_e7, top.lon_e7).expect("on the map");
        // Each column's longitude (28 px apart) and each cell's latitude, on the pitch.
        let lons: Vec<i32> = (0..4)
            .map(|k| {
                (0..400_000)
                    .map(|step| top.lon_e7 + step * 250)
                    .find(|&lon| {
                        project(&projection, top.lat_e7, lon)
                            .is_some_and(|c| c.0 == origin.0 + 28 * 16 * k)
                    })
                    .expect("a longitude on the column")
            })
            .collect();
        let lat_of = |c: usize, r: usize| {
            (0..400_000)
                .map(|step| top.lat_e7 - step * 250)
                .find(|&lat| {
                    project(&projection, lat, lons[c])
                        .is_some_and(|p| p.1 == origin.1 + 14 * 16 * r as i32)
                })
                .expect("a latitude on the pitch")
        };
        let lats: Vec<Vec<i32>> = (0..4)
            .map(|c| (0..6).map(|r| lat_of(c, r)).collect())
            .collect();
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let mut stacked_pairs = 0;
        for _scene in 0..300 {
            let mut cells: Vec<(usize, usize)> = (0..4)
                .flat_map(|c| (0..6).map(move |r| (c, r)))
                .filter(|_| next(3) != 0)
                .collect();
            if cells.is_empty() {
                cells.push((0, 0));
            }
            stacked_pairs += cells
                .windows(2)
                .filter(|w| w[0].0 == w[1].0 && w[1].1 == w[0].1 + 1)
                .count();
            let mut set = targets_new(cells.len()).expect("target slots");
            let mut policy = Vec::new();
            for (n, &(c, r)) in cells.iter().enumerate() {
                let detail = match next(3) {
                    0 => TrafficBlockDetail::Full,
                    1 => TrafficBlockDetail::AltitudeOnly,
                    _ => TrafficBlockDetail::SymbolOnly,
                };
                let flags = [0, T_LOW_QUALITY, T_LOW_QUALITY | 1][next(3) as usize];
                let target = Target {
                    lat_e7: lats[c][r],
                    lon_e7: lons[c],
                    addr: 0x100 + n as u32,
                    alt_ft: if detail == TrafficBlockDetail::SymbolOnly {
                        NO_ALT
                    } else {
                        27_000
                    },
                    ..block_target(flags)
                };
                targets_push(&mut set, &target).expect("well-formed target");
                policy.push(airborne_policy(&target, detail));
            }
            let mut list = list_new(traffic_caps(cells.len(), &NO_MARK).expect("capacity"))
                .expect("bounded list");
            let mut spans = block_spans_new(cells.len());
            build_traffic_spans(
                &mut list,
                &projection,
                &oa_geo::wgs84(),
                &set,
                &NO_MARK,
                Some(&policy),
                &mut spans,
            )
            .expect("traffic render");
            let columns = targets_columns(&set);
            // The symbol-only targets that drew no row are the ones listed blockless.
            let mut blockless: Vec<u32> = (0..cells.len())
                .filter(|&i| block_span(&spans, i).is_none())
                .map(|i| columns.addr[i])
                .collect();
            blockless.sort_unstable();
            let groups = collect_block_groups(&list, &projection, &columns, &blockless, &spans)
                .expect("the layout never refuses a frame");
            let mut expected_start = 0;
            for group in &groups {
                let i = columns
                    .addr
                    .iter()
                    .position(|&a| a == group.address)
                    .expect("a displayed target");
                let (start, rows) = block_span(&spans, i).expect("a block");
                assert_eq!(
                    (group.start as usize, (group.end - group.start) as usize),
                    (start, rows)
                );
                // Its own rows: at its own symbol, one pitch apart, and in drawing order.
                let centre = project(&projection, columns.lat_e7[i], columns.lon_e7[i]).unwrap();
                for k in 0..rows {
                    assert_eq!(list.texts.layer[start + k], LAYER_BLOCK);
                    assert_eq!(list.texts.x[start + k], centre.0 + 14 * 16);
                    assert_eq!(
                        list.texts.y[start + k],
                        centre.1 - 30 * 16 + 14 * 16 * k as i32
                    );
                }
                assert!(start >= expected_start, "blocks are in drawing order");
                expected_start = start + rows;
            }
            let mut grid = BlockGrid::new(
                cells.len(),
                projection.width,
                projection.height,
                BLOCK_GRID_TEXT_ENTRIES,
            )
            .expect("grid");
            let mut kept = Vec::new();
            declutter_blocks(
                &mut list,
                &BlockPass {
                    projection: &projection,
                    targets: &columns,
                    symbol_only: &blockless,
                    spans: &spans,
                    obstacle_start: None,
                    keep_out: (0, 0),
                },
                &mut kept,
                &mut BlockCounts::default(),
                &mut grid,
            )
            .expect("the declutter pass never refuses a frame");
        }
        assert!(
            stacked_pairs > 300,
            "the scenes stack targets: {stacked_pairs}"
        );
    }

    // Two targets one block pitch apart in a column, the upper with one text row and the lower
    // with two: the lower block's first row sits exactly where a second row of the upper block
    // would. Real traffic (whole-US hour, second 254) drew this and the layout pass refused the
    // frame, which failed the session: the upper block took the lower block's rows and the lower
    // found none.
    // REQ: OA-REG-019, OA-DSP-100
    #[test]
    fn stacked_blocks_one_pitch_apart_each_keep_their_own_rows() {
        let projection = block_projection();
        let (list, set, spans) = stacked_column(&[
            (TrafficBlockDetail::AltitudeOnly, 0),
            (TrafficBlockDetail::AltitudeOnly, T_LOW_QUALITY),
        ]);
        // The old matching by position refuses this scene.
        assert_eq!(
            collect_block_groups(
                &list,
                &projection,
                &targets_columns(&set),
                &[],
                &spans_by_pitch(&list, &projection, &targets_columns(&set)),
            )
            .err()
            .as_deref(),
            Some("displayed target has no corresponding data block")
        );
        let groups = collect_block_groups(&list, &projection, &targets_columns(&set), &[], &spans)
            .expect("every displayed target keeps its own block");
        let rows: Vec<u32> = groups.iter().map(|g| g.end - g.start).collect();
        assert_eq!(rows, vec![1, 2], "one row above, two rows below");
    }

    // Mutation killed: keep the speed or the Mode A line when shortening, drop the tag line or
    // the altitude, or size the shortened box from the whole block.
    // The rows are `UAL1`, `270`, `LQ`, `Z98 420`, `MODE A 1200 AGE 3s`. At text size 10 a
    // character advances 10 px and a row's bounds add 2 px of clearance on each side: the widest
    // kept row, `UAL1`, is 4 * 10 + 4 = 44 px; the Mode A row is 18 * 10 + 4 = 184. Rows are 14 px
    // apart and 16 px high with clearance: three rows are 2 * 14 + 16 = 44 px high, five are 72.
    // REQ: OA-REG-019, OA-DSP-085
    #[test]
    fn a_full_block_shortens_to_callsign_altitude_and_tags() {
        let (mut list, _, groups) =
            drawn_block(block_target(T_LOW_QUALITY), TrafficBlockDetail::Full);
        let group = groups[0];
        assert_eq!(
            block_rows(&list),
            ["UAL1", "270", "LQ", "Z98 420", "MODE A 1200 AGE 3s"]
        );
        let whole = group.original;
        assert_eq!((whole.x1 - whole.x0, whole.y1 - whole.y0), (184, 72));
        let reduced = reduced_block(&list, &group)
            .expect("measurable block")
            .expect("a full block can be shortened");
        assert_eq!((reduced.kept, reduced.altitude_len), (3, 3));
        assert_eq!(
            (
                reduced.bounds.x1 - reduced.bounds.x0,
                reduced.bounds.y1 - reduced.bounds.y0
            ),
            (44, 44)
        );
        assert_eq!((reduced.bounds.x0, reduced.bounds.y0), (whole.x0, whole.y0));
        apply_reduced(&mut list, &group, reduced).expect("shorten");
        assert_eq!(block_rows(&list), ["UAL1", "270", "LQ", "", ""]);
        let (start, _) = block_group_text_span(&group).expect("span");
        assert_eq!(block_bounds(&list, start, start + 3), Ok(reduced.bounds));
    }

    // Mutation killed: refuse to shorten the smallest block that has something to drop, or keep the
    // tag row's place for a block with no tags.
    // The rows are `UAL1`, `270`, `Z98 420`: with no tag and no Mode A line, only line 3 goes.
    // REQ: OA-REG-019, OA-DSP-085
    #[test]
    fn a_three_row_block_with_no_tags_shortens_to_two_rows() {
        let mut target = block_target(0);
        target.ident = oa_display::core::traffic::NO_IDENT;
        target.ident_age_s = u32::MAX;
        target.ident_state = oa_display::core::traffic::IDENT_UNKNOWN;
        let (list, _, groups) = drawn_block(target, TrafficBlockDetail::Full);
        assert_eq!(block_rows(&list), ["UAL1", "270", "Z98 420"]);
        let reduced = reduced_block(&list, &groups[0])
            .expect("measurable block")
            .expect("line 3 can be dropped");
        assert_eq!((reduced.kept, reduced.altitude_len), (2, 3));
    }

    // Mutation killed: shorten a block that has no speed or Mode A line to drop, which would lose
    // the altitude or a tag.
    // REQ: OA-REG-019, OA-DSP-085
    #[test]
    fn a_block_with_nothing_to_drop_is_not_shortened() {
        let cases = [
            (
                block_target(T_LOW_QUALITY),
                TrafficBlockDetail::AltitudeOnly,
            ),
            (block_target(0), TrafficBlockDetail::AltitudeOnly),
            (
                Target {
                    alt_ft: NO_ALT,
                    vrate_fpm: NO_VRATE,
                    ..block_target(T_LOW_QUALITY)
                },
                TrafficBlockDetail::SymbolOnly,
            ),
        ];
        for (target, detail) in cases {
            let (list, _, groups) = drawn_block(target, detail);
            assert_eq!(
                reduced_block(&list, &groups[0]).map(|reduced| reduced.is_some()),
                Ok(false),
                "{:?}",
                block_rows(&list)
            );
        }
    }

    // Mutation killed: take the callsign for a tag, or miss a tag row because of the Mode A line
    // after it.
    // REQ: OA-DSP-085
    #[test]
    fn the_tag_row_is_found_by_its_content() {
        let found = |target: Target, detail| {
            let (list, _, groups) = drawn_block(target, detail);
            tag_row(&list, &groups[0])
        };
        // callsign, altitude and speed, Mode A: no tag row.
        assert_eq!(found(block_target(0), TrafficBlockDetail::Full), Ok(None));
        // callsign, altitude and speed, tags, Mode A: the tag row is the third.
        assert_eq!(
            found(block_target(T_LOW_QUALITY), TrafficBlockDetail::Full),
            Ok(Some(2))
        );
        // A callsign that is also a tag word (`LQ`) is not the tag row of a longer block.
        let mut named = block_target(0);
        named.callsign = *b"LQ\0\0\0\0\0\0";
        assert_eq!(found(named, TrafficBlockDetail::Full), Ok(None));
        named.flags = T_LOW_QUALITY;
        assert_eq!(found(named, TrafficBlockDetail::Full), Ok(Some(2)));
        // altitude, tags.
        assert_eq!(
            found(
                block_target(T_LOW_QUALITY),
                TrafficBlockDetail::AltitudeOnly
            ),
            Ok(Some(1))
        );
        assert_eq!(
            found(block_target(0), TrafficBlockDetail::AltitudeOnly),
            Ok(None)
        );
        // The only row of a symbol-only block.
        let symbol = Target {
            alt_ft: NO_ALT,
            vrate_fpm: NO_VRATE,
            ..block_target(T_LOW_QUALITY)
        };
        assert_eq!(found(symbol, TrafficBlockDetail::SymbolOnly), Ok(Some(0)));
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> TextBounds {
        TextBounds { x0, y0, x1, y1 }
    }

    // Mutation killed: place the shortened block when the whole one fits, fail to try it when the
    // whole one does not, or report it placed when neither fits.
    // The view is 800 by 600. Four bands of priority text cover all of it except a hole the size
    // of the shortened block (44 by 44 px) at the first place the chooser tries for such a block:
    // the whole block (184 by 72) overlaps a band wherever it goes, the shortened one fits the hole.
    // REQ: OA-REG-019, OA-DSP-085
    #[test]
    fn the_placer_tries_the_whole_block_then_the_shortened_one_then_gives_up() {
        let (list, _, groups) = drawn_block(block_target(T_LOW_QUALITY), TrafficBlockDetail::Full);
        let group = groups[0];
        let projection = block_projection();
        let symbols = [group.center];
        let choose = |priority: &[TextBounds]| {
            choose_renderable_block(
                &group,
                &list,
                &projection,
                BlockPlacementObstacles {
                    placed: &[],
                    priority,
                },
                &symbols,
                &[],
            )
            .expect("placement")
        };
        assert!(
            matches!(
                choose(&[]),
                BlockChoice::Whole(bounds) if (bounds.x1 - bounds.x0, bounds.y1 - bounds.y0) == (184, 72)
            ),
            "nothing obstructs the whole block"
        );
        let hole = choose_block_bounds(
            group.center,
            44,
            44,
            BlockPlacementObstacles {
                placed: &[],
                priority: &[],
            },
            &symbols,
            &[],
            &projection,
        );
        let bands = [
            rect(0, 0, 800, hole.y0),
            rect(0, hole.y1, 800, 600),
            rect(0, hole.y0, hole.x0, hole.y1),
            rect(hole.x1, hole.y0, 800, hole.y1),
        ];
        assert!(
            matches!(
                choose(&bands),
                BlockChoice::Shortened(reduced)
                    if reduced.bounds == hole && (reduced.kept, reduced.altitude_len) == (3, 3)
            ),
            "the shortened block fits the hole"
        );
        assert!(matches!(
            choose(&[rect(0, 0, 800, 600)]),
            BlockChoice::NotPlaced
        ));
        // A block with nothing to drop is not placed when the whole of it does not fit.
        let (alt_list, _, alt_groups) = drawn_block(
            block_target(T_LOW_QUALITY),
            TrafficBlockDetail::AltitudeOnly,
        );
        assert!(matches!(
            choose_renderable_block(
                &alt_groups[0],
                &alt_list,
                &projection,
                BlockPlacementObstacles {
                    placed: &[],
                    priority: &[rect(0, 0, 800, 600)],
                },
                &symbols,
                &[],
            ),
            Ok(BlockChoice::NotPlaced)
        ));
    }

    /// Priority text over the whole scope: rows of `W` that no block can be placed beside.
    fn cover_scope_with_text(list: &mut DisplayList) -> usize {
        let first = list.texts.x.len();
        for y in (0..600).step_by(12) {
            push_text(
                list,
                (0, y * 16),
                10,
                0,
                oa_display::core::palette::ALERT,
                oa_display::core::interaction::LAYER_INTERACTION,
                &"W".repeat(85),
            )
            .expect("cover row");
        }
        first
    }

    fn covered_block_scene(flags: u16) -> (DisplayList, TargetSet) {
        let mut set = targets_new(1).expect("one target slot");
        targets_push(&mut set, &block_target(flags)).expect("well-formed target");
        let extra = ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: 110,
            text_bytes: 110 * 85,
        };
        let caps =
            caps_add(&traffic_caps(1, &NO_MARK).expect("traffic caps"), &extra).expect("capacity");
        let mut list = list_new(caps).expect("bounded list");
        oa_display::core::traffic::build_traffic(
            &mut list,
            &block_projection(),
            &oa_geo::wgs84(),
            &set,
            &NO_MARK,
        )
        .expect("traffic render");
        (list, set)
    }

    // Mutation killed: count an unplaced block as placed, leave a row of it drawn, forget the mark
    // of a block that held a tag, or fail to put the block back when the obstruction goes.
    // The whole scope is covered by warning text, so the block, which `build_traffic` drew with
    // the rows `UAL1`, `270`, `LQ`, `Z98 420` and `MODE A 1200 AGE 3s`, cannot be placed whole or
    // shortened. It is counted NOT PLACED (and not DECLUTTERED), no row is drawn, and its symbol
    // is recorded for the dashed mark (it held the tag `LQ`). The second pass reuses the cached
    // groups and does the same; once the text is gone (a pass whose priority text starts after
    // the end of the list) the block is whole again and there is no mark.
    // REQ: OA-REG-019, OA-DSP-085
    #[test]
    fn an_unplaceable_block_hides_every_row_and_marks_its_symbol_and_returns_when_it_can() {
        let projection = block_projection();
        let (mut list, set) = covered_block_scene(T_LOW_QUALITY);
        let block_end = list.texts.x.len();
        let first_cover = cover_scope_with_text(&mut list);
        let mut groups = Vec::new();
        let mut counts = BlockCounts::default();
        declutter_scope_blocks(
            &mut list,
            &projection,
            &targets_columns(&set),
            &[],
            &mut groups,
            Some(first_cover),
            &mut counts,
        )
        .expect("first pass");
        assert_eq!(
            counts,
            BlockCounts {
                not_placed: 1,
                decluttered: 0,
                unplaced_marks: vec![groups[0].center],
            }
        );
        let shown: Vec<_> = (0..block_end).map(|row| text_at(&list, row)).collect();
        assert_eq!(shown, ["", "", "", "", ""]);
        let moved: Vec<_> = (0..block_end)
            .map(|row| (list.texts.x[row], list.texts.y[row]))
            .collect();

        // The same pass again, from the cached groups, changes nothing.
        let mut again = BlockCounts::default();
        declutter_scope_blocks(
            &mut list,
            &projection,
            &targets_columns(&set),
            &[],
            &mut groups,
            Some(first_cover),
            &mut again,
        )
        .expect("second pass");
        assert_eq!(again, counts);
        let moved_again: Vec<_> = (0..block_end)
            .map(|row| (list.texts.x[row], list.texts.y[row]))
            .collect();
        assert_eq!(moved_again, moved);

        // With the warning text out of the way the whole block is back in one piece.
        let cleared_from = list.texts.x.len();
        let mut clear = BlockCounts::default();
        declutter_scope_blocks(
            &mut list,
            &projection,
            &targets_columns(&set),
            &[],
            &mut groups,
            Some(cleared_from),
            &mut clear,
        )
        .expect("third pass");
        assert_eq!(clear, BlockCounts::default());
        let shown: Vec<_> = (0..block_end).map(|row| text_at(&list, row)).collect();
        assert_eq!(
            shown,
            ["UAL1", "270", "LQ", "Z98 420", "MODE A 1200 AGE 3s"]
        );
        let x = list.texts.x[0];
        for row in 0..block_end {
            assert_eq!(list.texts.x[row], x);
            assert_eq!(list.texts.y[row], list.texts.y[0] + row as i32 * 14 * 16);
        }
    }

    // Mutation killed: mark a block that held no tag, skip the mark of one that did, or draw the
    // mark outside the symbol's own footprint.
    // The same unplaced block with and without a tag (flags 0 gives the rows `UAL1`, `270`, `Z98 420`,
    // `MODE A ...`, no tag row): only the doubted one adds the dashes. They are
    // UNPLACED_MARK_LINES lines (3 dashes on each of 4 sides), every end inside `symbol_bounds`
    // (the footprint the placer reserves: 9 px up and left of the centre, 10 down and right).
    // REQ: OA-DSP-085
    #[test]
    fn a_doubted_unplaced_block_differs_from_an_undoubted_one_in_the_symbol_only() {
        use oa_display::core::traffic::UNPLACED_MARK_LINES;
        let projection = block_projection();
        let run = |flags: u16| {
            let (mut list, set) = covered_block_scene(flags);
            let lines_before = list.lines.x0.len();
            let cover = cover_scope_with_text(&mut list);
            let mut groups = Vec::new();
            let mut counts = BlockCounts::default();
            declutter_scope_blocks(
                &mut list,
                &projection,
                &targets_columns(&set),
                &[],
                &mut groups,
                Some(cover),
                &mut counts,
            )
            .expect("pass");
            assert_eq!(counts.not_placed, 1, "flags {flags}");
            append_unplaced_marks(&mut list, &counts).expect("marks");
            (list, lines_before, groups[0].center)
        };
        let (plain, plain_before, _) = run(0);
        assert_eq!(plain.lines.x0.len(), plain_before);
        let (doubted, doubted_before, center) = run(T_LOW_QUALITY);
        assert_eq!(doubted_before, plain_before);
        assert_eq!(doubted.lines.x0.len(), doubted_before + UNPLACED_MARK_LINES);
        let symbol = symbol_bounds(center);
        for line in doubted_before..doubted.lines.x0.len() {
            for (x, y) in [
                (doubted.lines.x0[line], doubted.lines.y0[line]),
                (doubted.lines.x1[line], doubted.lines.y1[line]),
            ] {
                let (x, y) = (x / 16, y / 16);
                assert!(
                    (symbol.x0..=symbol.x1).contains(&x) && (symbol.y0..=symbol.y1).contains(&y),
                    "{x},{y} outside {symbol:?}"
                );
            }
        }
        // Every row of both blocks is hidden: the picture differs only by the dashes.
        for (list, rows) in [(&plain, 3), (&doubted, 4)] {
            assert!(block_rows(list)[..rows].iter().all(|row| row.is_empty()));
        }
    }

    // Mutation killed: leave the shortened block's rows cut when the obstruction is gone, or fail
    // to count it.
    // Four bands of warning text leave a hole the size of the shortened block, as in the chooser
    // test; the block is placed there with its speed and Mode A line dropped and counted
    // DECLUTTERED; the pass after, with the bands gone, restores every row.
    // REQ: OA-REG-019, OA-DSP-085
    #[test]
    fn a_shortened_block_is_counted_and_restored_when_the_obstruction_goes() {
        let projection = block_projection();
        let (mut list, set) = covered_block_scene(T_LOW_QUALITY);
        let block_end = list.texts.x.len();
        let center = {
            let (cx, cy) = (list.texts.x[0] - 14 * 16, list.texts.y[0] + 30 * 16);
            (cx, cy)
        };
        let symbols = [center];
        let hole = choose_block_bounds(
            center,
            44,
            44,
            BlockPlacementObstacles {
                placed: &[],
                priority: &[],
            },
            &symbols,
            &[],
            &projection,
        );
        // Text rows that cover the four bands: rows of W 10 px high, 12 px apart, whose bounds
        // (2 px of clearance each side) stay out of the hole.
        let first_cover = list.texts.x.len();
        let w = |chars: i32| "W".repeat(usize::try_from(chars).unwrap());
        for y in (0..600).step_by(12) {
            let (y0, y1) = (y - 2, y + 14);
            let overlaps_hole = y1 > hole.y0 && y0 < hole.y1;
            let spans: Vec<(i32, i32)> = if overlaps_hole {
                vec![(0, hole.x0 - 3), (hole.x1 + 3, 800)]
            } else {
                vec![(0, 800)]
            };
            for (x0, x1) in spans {
                if x1 - x0 < 10 {
                    continue;
                }
                push_text(
                    &mut list,
                    ((x0 + 2) * 16, (y + 2) * 16),
                    10,
                    0,
                    oa_display::core::palette::ALERT,
                    oa_display::core::interaction::LAYER_INTERACTION,
                    &w((x1 - x0 - 4) / 10),
                )
                .expect("band row");
            }
        }
        let mut groups = Vec::new();
        let mut counts = BlockCounts::default();
        declutter_scope_blocks(
            &mut list,
            &projection,
            &targets_columns(&set),
            &[],
            &mut groups,
            Some(first_cover),
            &mut counts,
        )
        .expect("first pass");
        assert_eq!(
            counts,
            BlockCounts {
                not_placed: 0,
                decluttered: 1,
                unplaced_marks: vec![],
            }
        );
        let shown: Vec<_> = (0..block_end).map(|row| text_at(&list, row)).collect();
        assert_eq!(shown, ["UAL1", "270", "LQ", "", ""]);

        let cleared_from = list.texts.x.len();
        let mut clear = BlockCounts::default();
        declutter_scope_blocks(
            &mut list,
            &projection,
            &targets_columns(&set),
            &[],
            &mut groups,
            Some(cleared_from),
            &mut clear,
        )
        .expect("second pass");
        assert_eq!(clear, BlockCounts::default());
        let shown: Vec<_> = (0..block_end).map(|row| text_at(&list, row)).collect();
        assert_eq!(
            shown,
            ["UAL1", "270", "LQ", "Z98 420", "MODE A 1200 AGE 3s"]
        );
    }

    // Mutation killed: treat every symbol-only target as blockless, ignore the policy's ground
    // state, or return the addresses unsorted.
    // A symbol-only target is blockless when no doubt tag is active once the policy's ground state
    // replaces its own ground bits. 0x30: no flags. 0x20: low quality. 0x10: no flags but ground
    // unknown by policy. 0x40: its own `GND` bit, replaced by airborne. 0x50: altitude-only. 0x60: no policy at
    // all in the frame (`None`).
    // REQ: OA-DSP-085
    #[test]
    fn only_a_symbol_only_target_with_no_tag_to_show_is_blockless() {
        use oa_display::core::traffic::T_ON_GROUND;
        let rows = [
            (
                0x30,
                0,
                TrafficBlockDetail::SymbolOnly,
                TrafficGround::Airborne,
            ),
            (
                0x20,
                T_LOW_QUALITY,
                TrafficBlockDetail::SymbolOnly,
                TrafficGround::Airborne,
            ),
            (
                0x10,
                0,
                TrafficBlockDetail::SymbolOnly,
                TrafficGround::Unknown,
            ),
            (
                0x40,
                T_ON_GROUND,
                TrafficBlockDetail::SymbolOnly,
                TrafficGround::Airborne,
            ),
            (
                0x50,
                0,
                TrafficBlockDetail::AltitudeOnly,
                TrafficGround::Airborne,
            ),
            (
                0x08,
                0,
                TrafficBlockDetail::SymbolOnly,
                TrafficGround::NotReported,
            ),
            (
                0x09,
                T_ON_GROUND,
                TrafficBlockDetail::SymbolOnly,
                TrafficGround::NotReported,
            ),
        ];
        let mut set = targets_new(8).expect("slots");
        for (address, flags, _, _) in rows {
            let mut target = block_target(flags);
            target.addr = address;
            targets_push(&mut set, &target).expect("target");
        }
        let mut policies: Vec<_> = rows
            .iter()
            .map(|&(address, _, detail, ground)| TrafficBlockPolicy {
                address,
                detail,
                flight_callsign: None,
                ground,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
            .collect();
        policies.sort_unstable_by_key(|policy| policy.address);
        assert_eq!(
            blockless_targets(&targets_columns(&set), Some(&policies)),
            vec![0x08, 0x30, 0x40]
        );
        assert!(blockless_targets(&targets_columns(&set), None).is_empty());
    }

    // Mutation killed: print only one of the two counts, or none when only the declutter count is
    // above zero. Each count is its own notice: NOT PLACED on the data-block row, DECLUTTERED
    // on the track-loss row.
    // REQ: OA-REG-020, OA-DSP-085
    #[test]
    fn the_notice_and_the_warning_name_both_counts() {
        let mut s = new_surveillance();
        assert!(!surveillance_current_warnings(&s)
            .expect("warnings")
            .iter()
            .any(|warning| warning.starts_with("DATA BLOCK")));
        for (not_placed, decluttered, text) in [
            (2, 0, "DATA BLOCK +2 NOT PLACED"),
            (0, 3, "DATA BLOCK +3 DECLUTTERED"),
            (2, 3, "DATA BLOCK +2 NOT PLACED"),
            (2, 3, "DATA BLOCK +3 DECLUTTERED"),
        ] {
            s.data_blocks_not_placed = not_placed;
            s.data_blocks_decluttered = decluttered;
            assert!(
                surveillance_current_warnings(&s)
                    .expect("warnings")
                    .iter()
                    .any(|warning| warning == text),
                "{text}"
            );
        }
    }

    // Mutation killed: show ground for a track that was never reported on the ground, keep it after
    // an airborne position, or show an expired report as current.
    // `ground_for_block` reads `GroundCausality::state`. No entry, or `Airborne`: no tag.
    // `OnGround` and the report under GROUND_EXPIRY_NS (15 s) old: on the ground. `OnGround` and
    // 15 s old or older: unknown (OA-REG-022). `Unknown` (a tie or a contradicted report): unknown
    // at any age. A report stamped ahead of `now` has a negative age and holds.
    // REQ: OA-DSP-088
    // REQ: OA-REG-022
    #[test]
    fn the_ground_state_of_a_block_follows_the_sessions_ground_field() {
        let order = |source_ns| CausalOrder {
            source_ns,
            sequence: 1,
        };
        let mut ground = BTreeMap::new();
        ground.insert(
            1,
            GroundCausality {
                latest: order(100 * SECOND_NS),
                state: GroundEvidence::OnGround,
            },
        );
        ground.insert(
            2,
            GroundCausality {
                latest: order(100 * SECOND_NS),
                state: GroundEvidence::Airborne,
            },
        );
        ground.insert(
            4,
            GroundCausality {
                latest: order(100 * SECOND_NS),
                state: GroundEvidence::Unknown,
            },
        );
        let at = |address, seconds_after: i64| {
            ground_for_block(
                &ground,
                address,
                100 * SECOND_NS + seconds_after * SECOND_NS,
            )
        };
        assert_eq!(at(3, 0), TrafficGround::NotReported, "no entry");
        assert_eq!(at(2, 0), TrafficGround::NotReported, "cleared");
        assert_eq!(
            at(2, 20),
            TrafficGround::NotReported,
            "cleared stays cleared"
        );
        assert_eq!(at(1, -2), TrafficGround::OnGround, "stamped ahead");
        assert_eq!(at(1, 0), TrafficGround::OnGround);
        assert_eq!(at(1, 14), TrafficGround::OnGround);
        assert_eq!(
            ground_for_block(&ground, 1, 100 * SECOND_NS + GROUND_EXPIRY_NS - 1),
            TrafficGround::OnGround
        );
        assert_eq!(
            ground_for_block(&ground, 1, 100 * SECOND_NS + GROUND_EXPIRY_NS),
            TrafficGround::Unknown
        );
        assert_eq!(at(1, 20), TrafficGround::Unknown);
        assert_eq!(at(4, 0), TrafficGround::Unknown, "tie or contradicted");
        assert_eq!(at(4, 20), TrafficGround::Unknown, "unknown does not expire");
        assert_eq!(at(4, 3_600), TrafficGround::Unknown);
    }

    // Mutation killed: tag a track that has no ground history, miss a ground report, or keep `GND`
    // after the track's next position.
    // Two tracks hold 20 000 ft (drawn `200`). Frames at 1 s and 2 s carry positions only: no
    // block carries a ground tag. At 3 s a ground report for 0x123456 arrives: one block shows
    // `GND` below its altitude, the other nothing. At 4 s both report positions again (source
    // time 4 s, later than the report): the ground state is cleared and no block has a tag.
    // REQ: OA-DSP-088
    #[test]
    fn a_ground_report_shows_gnd_until_the_next_position_clears_it() -> Result<(), String> {
        let mut s = new_surveillance();
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        let mut sequence = 0u64;
        let mut frame = |s: &mut Surveillance,
                         seconds: i64,
                         with_ground: bool|
         -> Result<Vec<String>, String> {
            let time = seconds * SECOND_NS;
            surveillance_begin(s, time)?;
            for (address, longitude) in [(0x123456, -870_000_000), (0x123457, -869_000_000)] {
                if with_ground && address == 0x123456 {
                    sequence += 1;
                    surveillance_event(s, &ground(time, time - 100_000_000, address, sequence))?;
                } else {
                    sequence += 1;
                    let event =
                        position_with(time, address, sequence, longitude, 10_000, Some(20_000));
                    surveillance_event(s, &event)?;
                }
            }
            surveillance_finish_with_traffic_policy_and_track_period(
                s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?;
            Ok((0..s.scope.list.texts.layer.len())
                .filter(|&row| s.scope.list.texts.layer.get(row) == Some(&LAYER_BLOCK))
                .map(|row| text_at(&s.scope.list, row).to_owned())
                .collect())
        };
        let count = |texts: &[String], what: &str| texts.iter().filter(|t| *t == what).count();
        for seconds in [1, 2] {
            let texts = frame(&mut s, seconds, false)?;
            assert_eq!(count(&texts, "GND") + count(&texts, "GND?"), 0, "{texts:?}");
        }
        let texts = frame(&mut s, 3, true)?;
        assert_eq!(count(&texts, "GND"), 1, "{texts:?}");
        assert_eq!(count(&texts, "GND?"), 0, "{texts:?}");
        assert_eq!(texts.iter().filter(|t| t.starts_with("200")).count(), 2);
        let texts = frame(&mut s, 4, false)?;
        assert_eq!(count(&texts, "GND") + count(&texts, "GND?"), 0, "{texts:?}");
        Ok(())
    }

    fn ground_unknown(
        receipt_ns: i64,
        source_ns: i64,
        address: u32,
        sequence: u64,
    ) -> NormalizedEvent {
        let mut event = ground(receipt_ns, source_ns, address, sequence);
        event.kind = EventKind::GroundUnknown;
        event
    }

    /// One frame at `seconds` with `events`, rendered; the text of every data-block row.
    fn block_texts(
        s: &mut Surveillance,
        seconds: i64,
        events: &[NormalizedEvent],
    ) -> Result<Vec<String>, String> {
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: None,
                interim_ft: None,
                owner_unit: None,
            })
        };
        surveillance_begin(s, seconds * SECOND_NS)?;
        for event in events {
            surveillance_event(s, event)?;
        }
        surveillance_finish_with_traffic_policy_and_track_period(
            s,
            None,
            true,
            None,
            &mut selector,
            SECOND_NS,
        )?;
        Ok((0..s.scope.list.texts.layer.len())
            .filter(|&row| s.scope.list.texts.layer.get(row) == Some(&LAYER_BLOCK))
            .map(|row| text_at(&s.scope.list, row).to_owned())
            .collect())
    }

    fn tag_count(texts: &[String], what: &str) -> usize {
        texts.iter().filter(|t| *t == what).count()
    }

    // Mutation killed: show nothing, or `GND`, for a ground report and a position report at one
    // source time. The stream cannot order them, so the block shows `GND?` in either arrival order.
    // REQ: OA-DSP-088
    // REQ: OA-REG-022
    #[test]
    fn a_ground_and_position_tie_shows_gnd_question_in_either_order() -> Result<(), String> {
        let mut s = new_surveillance();
        let [pos_first, ground_first] = [0x123456, 0x123457];
        seed_confirmed_tracks(&mut s, &[pos_first, ground_first])?;
        let tied = 3 * SECOND_NS;
        let texts = block_texts(
            &mut s,
            3,
            &[
                position(tied, tied, pos_first, 10),
                ground(tied, tied, pos_first, 11),
                ground(tied, tied, ground_first, 12),
                position(tied, tied, ground_first, 13),
            ],
        )?;
        assert_eq!(tag_count(&texts, "GND?"), 2, "{texts:?}");
        assert_eq!(tag_count(&texts, "GND"), 0, "{texts:?}");
        Ok(())
    }

    // Mutation killed: show nothing for a ground report the stream contradicts (a ground flag at
    // 300 kt becomes GroundUnknown), whether it follows an airborne position or a ground report.
    // REQ: OA-DSP-088
    #[test]
    fn a_contradicted_ground_report_shows_gnd_question() -> Result<(), String> {
        let mut s = new_surveillance();
        let [after_position, after_ground] = [0x123456, 0x123457];
        seed_confirmed_tracks(&mut s, &[after_position, after_ground])?;
        let texts = block_texts(
            &mut s,
            3,
            &[ground(3 * SECOND_NS, 3 * SECOND_NS, after_ground, 10)],
        )?;
        assert_eq!(tag_count(&texts, "GND"), 1, "{texts:?}");
        let at = 4 * SECOND_NS;
        let texts = block_texts(
            &mut s,
            4,
            &[
                ground_unknown(at, at, after_position, 11),
                ground_unknown(at, at, after_ground, 12),
            ],
        )?;
        assert_eq!(tag_count(&texts, "GND?"), 2, "{texts:?}");
        assert_eq!(tag_count(&texts, "GND"), 0, "{texts:?}");
        Ok(())
    }

    // Mutation killed: let `Unknown` expire like a ground report, or fail to clear it on a later
    // airborne position, or to replace it on a later ground report.
    // REQ: OA-DSP-088
    // REQ: OA-REG-022
    #[test]
    fn unknown_ground_persists_until_a_later_position_or_ground_report() -> Result<(), String> {
        let mut s = new_surveillance();
        let [to_airborne, to_ground] = [0x123456, 0x123457];
        seed_confirmed_tracks(&mut s, &[to_airborne, to_ground])?;
        let at = 3 * SECOND_NS;
        block_texts(
            &mut s,
            3,
            &[
                ground_unknown(at, at, to_airborne, 10),
                ground_unknown(at, at, to_ground, 11),
            ],
        )?;
        // Well past GROUND_EXPIRY_NS with no new report, the state is still unknown.
        for address in [to_airborne, to_ground] {
            assert_eq!(
                ground_for_block(&s.ground_transitions, address, at + GROUND_EXPIRY_NS * 4),
                TrafficGround::Unknown
            );
            assert_eq!(
                ground_state_for_track(&s.ground_transitions, address, at + GROUND_EXPIRY_NS * 4),
                oa_ca::GROUND_UNKNOWN
            );
        }
        let texts = block_texts(&mut s, 4, &[])?;
        assert_eq!(tag_count(&texts, "GND?"), 2, "{texts:?}");
        let later = 5 * SECOND_NS;
        let texts = block_texts(
            &mut s,
            5,
            &[
                position(later, later, to_airborne, 12),
                ground(later, later, to_ground, 13),
            ],
        )?;
        assert_eq!(tag_count(&texts, "GND?"), 0, "{texts:?}");
        assert_eq!(tag_count(&texts, "GND"), 1, "{texts:?}");
        assert_eq!(
            ground_for_block(&s.ground_transitions, to_airborne, later),
            TrafficGround::NotReported
        );
        assert_eq!(
            ground_for_block(&s.ground_transitions, to_ground, later),
            TrafficGround::OnGround
        );
        Ok(())
    }

    // Mutation killed: show an expired ground report as `GND` or as nothing; it is `GND?`.
    // REQ: OA-DSP-088
    // REQ: OA-REG-022
    #[test]
    fn an_expired_ground_report_is_still_gnd_question() -> Result<(), String> {
        let mut s = new_surveillance();
        let address = 0x123456;
        seed_confirmed_tracks(&mut s, &[address])?;
        let at = 3 * SECOND_NS;
        block_texts(&mut s, 3, &[ground(at, at, address, 10)])?;
        assert_eq!(
            ground_for_block(&s.ground_transitions, address, at + GROUND_EXPIRY_NS - 1),
            TrafficGround::OnGround
        );
        assert_eq!(
            ground_for_block(&s.ground_transitions, address, at + GROUND_EXPIRY_NS),
            TrafficGround::Unknown
        );
        Ok(())
    }

    // Mutation killed: hand conflict alert or MSAW anything but GROUND_UNKNOWN for a tie or an
    // unknown ground state.
    // REQ: OA-DSP-088
    // REQ: OA-REG-022
    #[test]
    fn a_tie_and_an_unknown_ground_state_give_conflict_alert_and_msaw_ground_unknown(
    ) -> Result<(), String> {
        let mut s = new_surveillance();
        let [tie, unknown] = [0x123456, 0x123457];
        seed_confirmed_tracks(&mut s, &[tie, unknown])?;
        let at = 3 * SECOND_NS;
        block_texts(
            &mut s,
            3,
            &[
                position(at, at, tie, 10),
                ground(at, at, tie, 11),
                ground_unknown(at, at, unknown, 12),
            ],
        )?;
        for address in [tie, unknown] {
            assert_eq!(
                ground_state_for_track(&s.ground_transitions, address, at),
                oa_ca::GROUND_UNKNOWN
            );
            assert_eq!(
                ground_state_for_msaw(&s.ground_transitions, address, at),
                oa_msaw::GROUND_UNKNOWN
            );
        }
        Ok(())
    }

    // Mutation killed: treat a report with exactly the latest `(source time, sequence)` as newer.
    // It is a replay, so it is stale; a later sequence at the same time and state still wins.
    // REQ: OA-DSP-088
    // REQ: OA-REG-022
    #[test]
    fn a_report_at_the_latest_order_is_stale_and_a_later_sequence_wins() {
        let order = |sequence| CausalOrder {
            source_ns: 3 * SECOND_NS,
            sequence,
        };
        let evidence = GroundCausality {
            latest: order(5),
            state: GroundEvidence::OnGround,
        };
        assert_eq!(
            ground_resolution(&evidence, order(5), GroundEvidence::OnGround),
            None
        );
        assert_eq!(
            ground_resolution(&evidence, order(6), GroundEvidence::OnGround),
            Some((order(6), GroundEvidence::OnGround))
        );
        assert_eq!(
            ground_resolution(&evidence, order(4), GroundEvidence::OnGround),
            None
        );
        // A different state at the same source time is a tie: unknown, at the later order.
        assert_eq!(
            ground_resolution(&evidence, order(4), GroundEvidence::Airborne),
            Some((order(5), GroundEvidence::Unknown))
        );
    }

    // Derivation: the list reserves one text row for each strip row the session writes: the mode
    // row (1), the two console rows, the two safety rows, the data-block row, the track-loss row,
    // the alert-control notice and the fixed note rows; and the bytes of the longest text of each.
    // REQ: OA-REG-020, OA-CA-060
    #[test]
    fn the_status_reservation_counts_every_strip_row_including_the_alert_control_notice() {
        assert_eq!(
            status_aux_text_rows().unwrap(),
            1 + 2 + 2 + 1 + 1 + 1 + NOTE_TEXT_ROWS
        );
        assert_eq!(
            status_aux_text_bytes().unwrap(),
            STATUS_AUX_TEXT_BYTES
                + 64
                + 119
                + crate::alert_control::NOTICE_MAX_CHARS
                + NOTE_TEXT_BYTES
        );
    }

    // ---- The block index: the same layout as the exhaustive placement. ----

    /// One synthetic scene for the placer: `targets` blocks in the pixel box `region`
    /// (left, top, right, bottom), `labels` map labels over the whole scope and `warnings` rows of
    /// warning text placed after the blocks. Deterministic in `seed`.
    struct IndexScene {
        list: DisplayList,
        set: TargetSet,
        warning_start: usize,
    }

    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *state >> 33
    }

    fn lcg_range(state: &mut u64, low: i32, high: i32) -> i32 {
        let span = u64::try_from(high - low).expect("ordered range");
        low + i32::try_from(lcg(state) % span).expect("fits")
    }

    fn index_scene(
        seed: u64,
        targets: usize,
        region: (i32, i32, i32, i32),
        labels: usize,
        warnings: usize,
    ) -> IndexScene {
        use oa_display::core::project::unproject;
        let projection = block_projection();
        let mut state = seed;
        let mut set = targets_new(targets.max(1)).expect("target slots");
        for index in 0..targets {
            let x = lcg_range(&mut state, region.0, region.2);
            let y = lcg_range(&mut state, region.1, region.3);
            let (lat_e7, lon_e7) = unproject(&projection, x * 16, y * 16).expect("on the globe");
            let mut target = block_target(
                [0, T_LOW_QUALITY, 3, 48, 1 | 16 | 64]
                    [usize::try_from(lcg_range(&mut state, 0, 5)).expect("index")],
            );
            target.addr = 0x100 + u32::try_from(index).expect("small");
            target.lat_e7 = lat_e7;
            target.lon_e7 = lon_e7;
            target.callsign = *b"UAL1\0\0\0\0";
            if lcg(&mut state) % 3 == 0 {
                target.callsign = *b"SWA2468\0";
            }
            targets_push(&mut set, &target).expect("well-formed target");
        }
        let extra = ListCaps {
            lines: 0,
            rects: 0,
            circles: 0,
            polylines: 0,
            poly_vertices: 0,
            texts: labels + warnings,
            text_bytes: (labels + warnings) * 48,
        };
        let caps = caps_add(
            &traffic_caps(targets.max(1), &NO_MARK).expect("traffic caps"),
            &extra,
        )
        .expect("capacity");
        let mut list = list_new(caps).expect("bounded list");
        oa_display::core::traffic::build_traffic(
            &mut list,
            &projection,
            &oa_geo::wgs84(),
            &set,
            &NO_MARK,
        )
        .expect("traffic render");
        for index in 0..labels {
            let x = lcg_range(&mut state, -30, 830);
            let y = lcg_range(&mut state, 90, 620);
            let length = usize::try_from(lcg_range(&mut state, 2, 12)).expect("length");
            let layer = if index % 4 == 0 {
                LAYER_ARTCC_HIGH
            } else {
                LAYER_TEXT
            };
            push_text(
                &mut list,
                (x * 16, y * 16),
                10,
                0,
                oa_display::core::palette::TEXT,
                layer,
                &"FIXLBLABCDEF"[..length],
            )
            .expect("map label");
        }
        let warning_start = list.texts.x.len();
        for _ in 0..warnings {
            let x = lcg_range(&mut state, -10, 760);
            let y = lcg_range(&mut state, 100, 600);
            let length = usize::try_from(lcg_range(&mut state, 4, 40)).expect("length");
            push_text(
                &mut list,
                (x * 16, y * 16),
                10,
                0,
                oa_display::core::palette::ALERT,
                oa_display::core::interaction::LAYER_INTERACTION,
                &"W".repeat(length),
            )
            .expect("warning row");
        }
        IndexScene {
            list,
            set,
            warning_start,
        }
    }

    /// What a pass returned: map labels yielded, counts, the list, and each group's address, text
    /// start, symbol centre and bounds.
    type IndexPass = (
        usize,
        BlockCounts,
        DisplayList,
        Vec<(u32, u32, (i32, i32), TextBounds)>,
    );

    /// Runs the passes of a frame (blocks, then the warning text over them, then the cached
    /// groups once more) and returns what each left behind.
    fn index_scene_passes(scene: &mut IndexScene, exhaustive: bool) -> Vec<IndexPass> {
        index_scene_passes_with(scene, exhaustive, false).0
    }

    /// [`index_scene_passes`] with the dead-block skip switched off, and how many blocks took
    /// their flag from an earlier pass.
    fn index_scene_passes_with(
        scene: &mut IndexScene,
        exhaustive: bool,
        no_dead_skip: bool,
    ) -> (Vec<IndexPass>, usize) {
        let projection = block_projection();
        let mut grid = BlockGrid::new(
            targets_columns(&scene.set).addr.len(),
            projection.width,
            projection.height,
            BLOCK_GRID_TEXT_ENTRIES,
        )
        .expect("grid");
        grid.exhaustive = exhaustive;
        grid.no_dead_skip = no_dead_skip;
        let mut groups = Vec::new();
        let mut out = Vec::new();
        for obstacle_start in [None, Some(scene.warning_start), Some(scene.warning_start)] {
            let mut counts = BlockCounts::default();
            let spans = spans_by_pitch(&scene.list, &projection, &targets_columns(&scene.set));
            let yielded = declutter_blocks(
                &mut scene.list,
                &BlockPass {
                    projection: &projection,
                    targets: &targets_columns(&scene.set),
                    symbol_only: &[],
                    spans: &spans,
                    obstacle_start,
                    keep_out: (0, 0),
                },
                &mut groups,
                &mut counts,
                &mut grid,
            )
            .expect("declutter pass");
            out.push((
                yielded,
                counts,
                scene.list.clone(),
                groups
                    .iter()
                    .map(|group| (group.address, group.start, group.center, group.original))
                    .collect(),
            ));
        }
        (out, grid.dead_skipped)
    }

    // Mutation killed: skip a cell a candidate covers, count an obstacle listed in several cells
    // twice, drop an obstacle clamped to an edge cell, or order obstacles so the winner changes.
    // Derivation: the indexed placement only leaves out tests that cannot hit, so on every scene
    // below (a dense cluster, blocks along every screen edge, scattered traffic, map labels
    // part off screen, warning text of every length) its display lists, counts, yielded labels
    // and group records equal those of the exhaustive placement after each of three passes. The
    // scenes together place blocks in all eight directions, shorten some, leave some unplaced
    // and yield map labels, so each branch of the choice is compared.
    // Candidates that tie on warning overlap and outside area are told apart by the ordinary
    // overlap: the first has some, a later one has none, and the later one is chosen.
    // REQ: OA-REG-019
    #[test]
    fn candidates_tied_on_the_first_two_costs_are_told_apart_by_ordinary_overlap() {
        let projection = block_projection();
        let center = (400 * 16, 300 * 16);
        // The first candidate tried: east, 30 px out, 40 by 20.
        let first = TextBounds {
            x0: 430,
            y0: 290,
            x1: 470,
            y1: 310,
        };
        let placed = [first];
        let scene = BruteScene {
            obstacles: BlockPlacementObstacles {
                placed: &placed,
                priority: &[],
            },
            symbols: &[],
            labels: &[],
        };
        let chosen = place_block_bounds(center, 40, 20, &scene, (true, false), &projection);
        let all = place_block_bounds_all_costs(center, 40, 20, &scene, true, &projection);
        assert_eq!(
            (chosen.x0, chosen.y0, chosen.x1, chosen.y1),
            (all.x0, all.y0, all.x1, all.y1)
        );
        assert_eq!(overlap_area(chosen, first), 0);
        // With nothing in the way the first candidate keeps the win over every equal one.
        let clear = BruteScene {
            obstacles: BlockPlacementObstacles {
                placed: &[],
                priority: &[],
            },
            symbols: &[],
            labels: &[],
        };
        let kept = place_block_bounds(center, 40, 20, &clear, (true, false), &projection);
        assert_eq!((kept.x0, kept.y0), (first.x0, first.y0));
    }

    /// A scene of the given obstacles, as the exhaustive placement tests them.
    fn brute<'a>(
        placed: &'a [TextBounds],
        priority: &'a [TextBounds],
        symbols: &'a [(i32, i32)],
    ) -> BruteScene<'a> {
        BruteScene {
            obstacles: BlockPlacementObstacles { placed, priority },
            symbols,
            labels: &[],
        }
    }

    /// The symbol (as the center of its box) that takes exactly the place `bit` of a block, and
    /// no other place of it that the tests below look at: the box of the place's own middle.
    fn symbol_on_place(center: (i32, i32), width: i32, height: i32, bit: usize) -> (i32, i32) {
        let place = place_candidate(center, width, height, bit);
        ((place.x0 + width / 2) * 16, (place.y0 + height / 2) * 16)
    }

    // The places the view or a symbol takes are a mask; the places left are asked of the placed
    // blocks. A place taken only by a symbol, only by a block, by both, and the same mask over
    // blocks that move between passes.
    // REQ: OA-REG-019
    #[test]
    fn a_place_mask_gives_every_place_is_taken_whatever_takes_the_places() {
        let projection = block_projection();
        let (w, h) = (40, 20);
        let center = (400 * 16, 300 * 16);
        let all_places: Vec<TextBounds> = (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .map(|bit| place_candidate(center, w, h, bit))
            .collect();
        // Nothing takes a place in the middle of the view: no bit, and a block is needed on each.
        let bare = brute(&[], &[], &[]);
        let none = view_symbol_mask(center, (w, h), &bare, &projection, false);
        let beyond: u64 = (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .filter(|&bit| {
                place_is_outside(
                    place_candidate(center, w, h, bit),
                    placement_view(&projection),
                )
            })
            .fold(0, |m, bit| m | 1 << bit);
        assert_eq!(none, beyond);
        assert!(!every_place_is_taken_given(none, center, w, h, &bare));
        // Only by blocks: one on every place takes them all, one place short does not, and the
        // same mask answers for each (a block moving between passes changes only the list).
        assert!(every_place_is_taken_given(
            none,
            center,
            w,
            h,
            &brute(&all_places, &[], &[])
        ));
        for short in [0, 7, 23] {
            let mut fewer = all_places.clone();
            fewer.remove(short);
            // A block that overlaps no other place: the place alone is left bare.
            let scene = brute(&fewer, &[], &[]);
            let fresh = every_place_is_taken(center, (w, h), &scene, (&projection, false));
            assert_eq!(
                every_place_is_taken_given(none, center, w, h, &scene),
                fresh
            );
        }
        // Only by symbols: one on each of the 24 places takes every place whatever the blocks.
        let symbols: Vec<(i32, i32)> = (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .map(|bit| symbol_on_place(center, w, h, bit))
            .collect();
        let sym = brute(&[], &[], &symbols);
        let mask = view_symbol_mask(center, (w, h), &sym, &projection, false);
        assert_eq!(mask, (1u64 << BLOCK_PLACEMENT_MAX_CANDIDATES) - 1);
        assert!(every_place_is_taken_given(mask, center, w, h, &sym));
        // By both: symbols on the first place of each direction take those, the blocks on every
        // other place take the rest, and the same answer comes from the places as from the mask;
        // a block short on any one place of the rest leaves it free, as the places say.
        let sparse: Vec<(i32, i32)> = (0..BLOCK_PLACEMENT_DIRECTIONS.len())
            .map(|d| symbol_on_place(center, w, h, d))
            .collect();
        let scene_sym = brute(&[], &[], &sparse);
        let mask = view_symbol_mask(center, (w, h), &scene_sym, &projection, false);
        for d in 0..BLOCK_PLACEMENT_DIRECTIONS.len() {
            assert!(mask & (1 << d) != 0, "{d}");
        }
        let rest: Vec<TextBounds> = (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .filter(|b| mask & (1 << b) == 0)
            .map(|b| all_places[b])
            .collect();
        assert!(!rest.is_empty());
        let both = brute(&rest, &[], &sparse);
        assert!(every_place_is_taken_given(mask, center, w, h, &both));
        assert!(every_place_is_taken(
            center,
            (w, h),
            &both,
            (&projection, false)
        ));
        for drop in 0..rest.len() {
            let mut fewer = rest.clone();
            fewer.remove(drop);
            let scene = brute(&fewer, &[], &sparse);
            assert_eq!(
                every_place_is_taken_given(mask, center, w, h, &scene),
                every_place_is_taken(center, (w, h), &scene, (&projection, false)),
                "{drop}"
            );
        }
        // A place taken by nothing but warning text is not taken (the text is not a block).
        // (A place that no other place overlaps: the nearer rings overlap one another.)
        let alone = (0..rest.len())
            .find(|&i| (0..rest.len()).all(|j| i == j || overlap_area(rest[i], rest[j]) == 0))
            .expect("a place no other place overlaps");
        let first = [rest[alone]];
        let others: Vec<TextBounds> = (0..rest.len())
            .filter(|&j| j != alone)
            .map(|j| rest[j])
            .collect();
        let text_only = brute(&others, &first, &sparse);
        assert!(!every_place_is_taken_given(mask, center, w, h, &text_only));
        // At the corner of the view the places outside it are in the mask with no symbol.
        let corner = (3 * 16, 3 * 16);
        let outside = view_symbol_mask(corner, (w, h), &bare, &projection, false);
        assert!(outside != 0 && outside != (1u64 << BLOCK_PLACEMENT_MAX_CANDIDATES) - 1);
        for bit in 0..BLOCK_PLACEMENT_MAX_CANDIDATES {
            let place = place_candidate(corner, w, h, bit);
            assert_eq!(
                outside & (1 << bit) != 0,
                place_is_outside(place, placement_view(&projection)),
                "{bit}"
            );
        }
    }

    // The mask answers as the places do over random scenes, for both questions it serves: every
    // place taken, and the first clear place (which skips the masked places and asks the rest only
    // for warning text and placed blocks).
    // REQ: OA-REG-019
    #[test]
    fn a_place_mask_gives_the_places_taken_and_the_first_clear_place_of_every_random_scene() {
        let projection = block_projection();
        let mut state = 0xface_u64;
        let (mut dead, mut clear, mut tight, mut masked_bits) = (0u32, 0u32, 0u32, 0u32);
        for scene_no in 0..600usize {
            let crowd = 1 + scene_no % 60;
            let mut boxes = |count: usize, spread: i32| -> Vec<TextBounds> {
                (0..count)
                    .map(|_| {
                        let x0 = lcg_range(&mut state, 300 - spread, 500 + spread);
                        let y0 = lcg_range(&mut state, 220 - spread / 2, 380 + spread / 2);
                        TextBounds {
                            x0,
                            y0,
                            x1: x0 + lcg_range(&mut state, 1, 120),
                            y1: y0 + lcg_range(&mut state, 1, 40),
                        }
                    })
                    .collect()
            };
            let spread = [60, 150, 300][scene_no % 3];
            let priority = boxes(crowd % 7, spread);
            let placed = boxes(crowd * 2, spread);
            let symbols: Vec<(i32, i32)> = boxes(crowd * 2, spread)
                .iter()
                .map(|b| (b.x0 * 16, b.y0 * 16))
                .collect();
            let scene = brute(&placed, &priority, &symbols);
            let no_blocks = brute(&[], &priority, &symbols);
            for _ in 0..6 {
                let center = (
                    lcg_range(&mut state, 300, 500) * 16,
                    lcg_range(&mut state, 220, 380) * 16,
                );
                let (w, h) = (lcg_range(&mut state, 20, 90), lcg_range(&mut state, 10, 50));
                let mask = view_symbol_mask(center, (w, h), &no_blocks, &projection, false);
                // The mask is the view and the symbols, place by place, as the old test says it.
                let view = placement_view(&projection);
                for bit in 0..BLOCK_PLACEMENT_MAX_CANDIDATES {
                    let place = place_candidate(center, w, h, bit);
                    let by_old = place_is_outside(place, view)
                        || brute(&[], &[], &symbols).symbol_or_placed_blocks(place);
                    assert_eq!(mask & (1 << bit) != 0, by_old, "scene {scene_no} bit {bit}");
                }
                masked_bits += mask.count_ones();
                let taken = every_place_is_taken_given(mask, center, w, h, &scene);
                assert_eq!(
                    taken,
                    every_place_is_taken(center, (w, h), &scene, (&projection, false)),
                    "scene {scene_no}"
                );
                let masked = first_clear_block_bounds(
                    center,
                    w,
                    h,
                    &scene,
                    &projection,
                    (Some(mask), false),
                );
                assert_eq!(
                    masked,
                    first_clear_block_bounds(center, w, h, &scene, &projection, (None, false)),
                    "scene {scene_no}"
                );
                dead += u32::from(taken);
                clear += u32::from(masked.is_some());
                tight += u32::from(!taken && masked.is_none());
            }
        }
        // The scenes reach every case: blocks with every place taken, with a clear place, and
        // with places free of symbols and blocks that are still held by warning text.
        assert!(
            dead > 50 && clear > 300 && tight >= 1,
            "{dead} {clear} {tight}"
        );
        assert!(masked_bits > 2_000, "{masked_bits}");
    }

    // The placement that stops costing a candidate once it cannot win chooses what the one that
    // costs every candidate does, on scenes crowded enough for ties and empty enough for none.
    // REQ: OA-REG-019
    #[test]
    fn placing_without_costing_losing_candidates_equals_costing_every_candidate() {
        let projection = block_projection();
        let mut state = 0x5eed_u64;
        for scene_no in 0..400usize {
            let crowd = 1 + scene_no % 40;
            let mut boxes = |count: usize| -> Vec<TextBounds> {
                (0..count)
                    .map(|_| {
                        let x0 = lcg_range(&mut state, -50, 850);
                        let y0 = lcg_range(&mut state, 0, 650);
                        TextBounds {
                            x0,
                            y0,
                            x1: x0 + lcg_range(&mut state, 1, 120),
                            y1: y0 + lcg_range(&mut state, 1, 40),
                        }
                    })
                    .collect()
            };
            let priority = boxes(crowd % 7);
            let placed = boxes(crowd);
            let symbols: Vec<(i32, i32)> = boxes(crowd)
                .iter()
                .map(|b| (b.x0 * 16, b.y0 * 16))
                .collect();
            let labels: Vec<(usize, TextBounds)> = boxes(crowd).into_iter().enumerate().collect();
            let scene = BruteScene {
                obstacles: BlockPlacementObstacles {
                    placed: &placed,
                    priority: &priority,
                },
                symbols: &symbols,
                labels: &labels,
            };
            for _ in 0..8 {
                let center = (
                    lcg_range(&mut state, -20, 820) * 16,
                    lcg_range(&mut state, 100, 620) * 16,
                );
                let (w, h) = (
                    lcg_range(&mut state, 20, 190),
                    lcg_range(&mut state, 10, 60),
                );
                for with_map in [false, true] {
                    let fast =
                        place_block_bounds(center, w, h, &scene, (with_map, false), &projection);
                    let all =
                        place_block_bounds_all_costs(center, w, h, &scene, with_map, &projection);
                    assert_eq!(
                        (fast.x0, fast.y0, fast.x1, fast.y1),
                        (all.x0, all.y0, all.x1, all.y1)
                    );
                    if !with_map {
                        // The clear place is the best place whenever the best place is safe.
                        let clear = first_clear_block_bounds(
                            center,
                            w,
                            h,
                            &scene,
                            &projection,
                            (None, false),
                        )
                        .filter(|c| block_candidate_is_safe(&projection, *c, &scene));
                        let best_safe =
                            block_candidate_is_safe(&projection, all, &scene).then_some(all);
                        assert_eq!(
                            clear.map(|c| (c.x0, c.y0, c.x1, c.y1)),
                            best_safe.map(|c| (c.x0, c.y0, c.x1, c.y1))
                        );
                    }
                }
            }
        }
    }

    // Mutation killed: calling a block dead when one candidate place is open, leaving out the
    // outer ring or a base place, counting the warning text as a reason, or not counting a place
    // off the view.
    // Derivation: where the view, a symbol or a placed block takes all 24 candidate places of a
    // block (16 base places, 8 in the outer ring) no place is clear; on random scenes every dead
    // block has no clear place, and a block with a single place left open is not dead. The
    // scenes below put a symbol on every place of a block and leave one place bare in turn (a
    // bare place off the view is still taken).
    // REQ: OA-REG-019
    #[test]
    fn a_block_with_every_candidate_place_taken_has_no_clear_place() {
        let projection = block_projection();
        let mut state = 0xdead_u64;
        let (mut dead_seen, mut live_seen) = (0usize, 0usize);
        for scene_no in 0..120usize {
            let crowd = 300 + (scene_no % 24) * 120;
            let symbols: Vec<(i32, i32)> = (0..crowd)
                .map(|_| {
                    (
                        lcg_range(&mut state, -350, 1150) * 16,
                        lcg_range(&mut state, -250, 850) * 16,
                    )
                })
                .collect();
            let placed: Vec<TextBounds> = (0..(scene_no % 7))
                .map(|_| {
                    let x0 = lcg_range(&mut state, 250, 550);
                    let y0 = lcg_range(&mut state, 200, 400);
                    TextBounds {
                        x0,
                        y0,
                        x1: x0 + 60,
                        y1: y0 + 14,
                    }
                })
                .collect();
            let scene = BruteScene {
                obstacles: BlockPlacementObstacles {
                    placed: &placed,
                    priority: &[],
                },
                symbols: &symbols,
                labels: &[],
            };
            for _ in 0..6 {
                let center = (
                    lcg_range(&mut state, 350, 450) * 16,
                    lcg_range(&mut state, 250, 350) * 16,
                );
                let (w, h) = (
                    lcg_range(&mut state, 20, 190),
                    lcg_range(&mut state, 10, 60),
                );
                let dead = every_place_is_taken(center, (w, h), &scene, (&projection, false));
                let clear =
                    first_clear_block_bounds(center, w, h, &scene, &projection, (None, false));
                if dead {
                    dead_seen += 1;
                    assert!(clear.is_none(), "dead but clear at {center:?} {w}x{h}");
                } else {
                    live_seen += 1;
                }
                // A place taken by a symbol or the view stays taken without the placed blocks;
                // one taken by a placed block does not, so only this direction holds.
                let bare = BruteScene {
                    obstacles: BlockPlacementObstacles {
                        placed: &[],
                        priority: &[],
                    },
                    symbols: &symbols,
                    labels: &[],
                };
                if every_place_is_taken(center, (w, h), &bare, (&projection, false)) {
                    assert!(dead);
                }
            }
        }
        assert!(
            dead_seen > 200 && live_seen > 200,
            "{dead_seen} {live_seen}"
        );
        // One block, one symbol on each of the 40 places but one. The nearer rings overlap one
        // another, so a symbol on one place takes the places beside it as well: the block is dead
        // when every place has a symbol on it or is off the view, as the places say.
        let center = (400 * 16, 300 * 16);
        let (w, h) = (40, 20);
        let at: Vec<(i32, i32)> = (0..BLOCK_PLACEMENT_MAX_CANDIDATES)
            .map(|bit| {
                let b = place_candidate(center, w, h, bit);
                ((b.x0 + 10) * 16 + 8, (b.y0 + 10) * 16 + 8)
            })
            .collect();
        assert_eq!(at.len(), 40);
        let view = placement_view(&projection);
        let mut dead_cases = 0;
        for left_out in 0..=BLOCK_PLACEMENT_MAX_CANDIDATES {
            let symbols: Vec<(i32, i32)> = at
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != left_out)
                .map(|(_, &c)| c)
                .collect();
            let scene = BruteScene {
                obstacles: BlockPlacementObstacles {
                    placed: &[],
                    priority: &[],
                },
                symbols: &symbols,
                labels: &[],
            };
            let expected = (0..BLOCK_PLACEMENT_MAX_CANDIDATES).all(|bit| {
                let place = place_candidate(center, w, h, bit);
                overlap_area(place, place) != overlap_area(place, view)
                    || symbols
                        .iter()
                        .any(|&c| overlap_area(place, symbol_bounds(c)) > 0)
            });
            dead_cases += usize::from(expected);
            assert_eq!(
                every_place_is_taken(center, (w, h), &scene, (&projection, false)),
                expected,
                "place {left_out} left bare"
            );
        }
        assert!(dead_cases > 0);
    }

    // Mutation killed: trusting a block's flag from an earlier pass when the placed blocks that
    // took its places are not placed again, or never using it.
    // Derivation: over the synthetic scenes (dense ones with many blocks placed and unplaced,
    // blocks along the edges, warning text over the blocks in passes 2 and 3) the three passes
    // with the flags taken from the pass before leave the same display lists, counts, yields and
    // groups as the three with every block searched afresh, and the crowded scenes do take
    // flags from an earlier pass.
    // REQ: OA-REG-019
    #[test]
    fn skipping_the_blocks_known_to_be_boxed_in_leaves_every_pass_unchanged() {
        let shapes = [
            (60, (380, 300, 430, 330), 20, 4),
            (140, (100, 150, 700, 580), 120, 10),
            (2500, (0, 104, 800, 600), 40, 10),
            (1200, (200, 200, 600, 500), 40, 10),
            (90, (4, 108, 40, 590), 30, 6),
            (300, (300, 250, 500, 450), 200, 40),
            (12, (0, 104, 3, 108), 10, 2),
            (12, (797, 597, 800, 600), 10, 2),
        ];
        let mut skipped_total = 0usize;
        for seed in 1..=4u64 {
            for (shape, &(targets, region, labels, warnings)) in shapes.iter().enumerate() {
                let seed = seed * 100 + u64::try_from(shape).expect("small");
                let mut skipping = index_scene(seed, targets, region, labels, warnings);
                let mut full = index_scene(seed, targets, region, labels, warnings);
                let (got, skipped) = index_scene_passes_with(&mut skipping, false, false);
                let (want, none) = index_scene_passes_with(&mut full, false, true);
                assert_eq!(none, 0, "the full path takes no flag");
                skipped_total += skipped;
                for (pass, (got, want)) in got.iter().zip(&want).enumerate() {
                    assert_eq!(got.0, want.0, "yielded, seed {seed} pass {pass}");
                    assert_eq!(got.1, want.1, "counts, seed {seed} pass {pass}");
                    assert_eq!(got.3, want.3, "groups, seed {seed} pass {pass}");
                    assert!(got.2 == want.2, "display list, seed {seed} pass {pass}");
                }
            }
        }
        assert!(skipped_total > 50, "flags taken: {skipped_total}");
    }

    // REQ: OA-REG-019, OA-DSP-078
    #[test]
    fn the_indexed_layout_equals_the_exhaustive_layout_on_synthetic_scenes() {
        // (targets, region, labels, warnings)
        let shapes = [
            (60, (380, 300, 430, 330), 20, 4),
            (140, (100, 150, 700, 580), 120, 10),
            (90, (4, 108, 40, 590), 30, 6),
            (90, (760, 108, 796, 590), 30, 6),
            (90, (4, 108, 796, 136), 30, 6),
            (90, (4, 560, 796, 596), 30, 6),
            (30, (300, 250, 500, 450), 200, 40),
            (1, (400, 340, 401, 341), 0, 0),
            // Symbols straddling every corner and edge of the frame.
            (12, (0, 104, 3, 108), 10, 2),
            (12, (797, 104, 800, 108), 10, 2),
            (12, (0, 597, 3, 600), 10, 2),
            (12, (797, 597, 800, 600), 10, 2),
            (12, (0, 300, 3, 304), 10, 2),
            (12, (797, 300, 800, 304), 10, 2),
            (12, (400, 104, 404, 108), 10, 2),
            (12, (400, 597, 404, 600), 10, 2),
        ];
        let (mut directions, mut shortened, mut unplaced, mut yielded_labels, mut far) =
            ([false; 9], 0usize, 0usize, 0usize, 0usize);
        for seed in 1..=3u64 {
            for (shape, &(targets, region, labels, warnings)) in shapes.iter().enumerate() {
                let seed = seed * 100 + u64::try_from(shape).expect("small");
                let mut indexed = index_scene(seed, targets, region, labels, warnings);
                let mut exhaustive = index_scene(seed, targets, region, labels, warnings);
                let got = index_scene_passes(&mut indexed, false);
                let want = index_scene_passes(&mut exhaustive, true);
                assert_eq!(got.len(), want.len());
                for (pass, (got, want)) in got.iter().zip(&want).enumerate() {
                    assert_eq!(got.0, want.0, "yielded, seed {seed} pass {pass}");
                    assert_eq!(got.1, want.1, "counts, seed {seed} pass {pass}");
                    assert_eq!(got.3, want.3, "groups, seed {seed} pass {pass}");
                    assert!(got.2 == want.2, "display list, seed {seed} pass {pass}");
                }
                let (yielded, counts, list, groups) = &got[0];
                shortened += counts.decluttered;
                unplaced += counts.not_placed;
                yielded_labels += yielded;
                for &(_, start, center, bounds) in groups {
                    let shown = list.texts.len[usize::try_from(start).expect("small")] > 0;
                    if !shown {
                        continue;
                    }
                    let (x, y) = (center.0 / 16, center.1 / 16);
                    let dx = if bounds.x1 <= x {
                        0
                    } else if bounds.x0 >= x {
                        2
                    } else {
                        1
                    };
                    let dy = if bounds.y1 <= y {
                        0
                    } else if bounds.y0 >= y {
                        2
                    } else {
                        1
                    };
                    if (bounds.x0 - x).abs().max((bounds.y0 - y).abs()) >= 300 {
                        far += 1;
                    }
                    directions[dy * 3 + dx] = true;
                }
            }
        }
        assert!(
            directions
                .iter()
                .enumerate()
                .all(|(i, seen)| *seen || i == 4),
            "every direction is chosen somewhere: {directions:?}"
        );
        assert!(shortened > 0 && unplaced > 0 && yielded_labels > 0 && far > 0);
    }

    /// A session of `max_tracks` tracks whose tracker output table holds `max_drain_rows` rows.
    fn gap_session(max_tracks: usize, max_drain_rows: usize) -> Surveillance {
        let profile = SurveillanceProfile {
            max_tracks,
            max_drain_rows,
            max_candidate_pairs: candidate_capacity(
                max_tracks,
                DEFAULT_SURVEILLANCE_PROFILE.max_ca_work_per_frame,
            ),
            max_open_alerts: open_alert_capacity(max_tracks),
            ..DEFAULT_SURVEILLANCE_PROFILE
        };
        surveillance_new_with_profile(test_model(), test_config(100.0), profile)
            .expect("gap session")
    }

    /// Four confirmed aircraft (reports at 1, 2 and 3 s), then one cutoff at 63 s, a gap of the
    /// full 60 s, with `reports` of each aircraft in it. The output rows of that frame, or the
    /// refusal.
    fn rows_of_the_gap_frame(max_drain_rows: usize, reports: u32) -> Result<usize, String> {
        gap_frame(max_drain_rows, reports, true).map(|(rows, _)| rows)
    }

    /// [`rows_of_the_gap_frame`] with the table keeping every row (`keep_all`, the oracle: the
    /// table as it was) or only the rows of the frame's own time, and the frame's own text.
    fn gap_frame(
        max_drain_rows: usize,
        reports: u32,
        keep_all: bool,
    ) -> Result<(usize, String), String> {
        gap_frame_session(max_drain_rows, reports, keep_all).map(|(rows, text, _)| (rows, text))
    }

    /// [`gap_frame`], with the session the frame was finished in.
    fn gap_frame_session(
        max_drain_rows: usize,
        reports: u32,
        keep_all: bool,
    ) -> Result<(usize, String, Surveillance), String> {
        let mut s = gap_session(4, max_drain_rows);
        s.test_keep_all_rows = keep_all;
        let all: Vec<(u32, u32)> = (0..4).map(|k| (k, 1)).collect();
        for t_s in 1..=3 {
            loss_frame(&mut s, t_s, &all);
        }
        let time = 63 * SECOND_NS;
        surveillance_begin(&mut s, time)?;
        for k in 0..4u32 {
            for r in 0..reports {
                let sequence = 10_000 + u64::from(k) * 10 + u64::from(r);
                let event = position_with(
                    time,
                    0x0010_0000 + k,
                    sequence,
                    loss_lon(k),
                    0,
                    Some(20_000),
                );
                surveillance_event(&mut s, &event)?;
            }
        }
        let frame = surveillance_finish(&mut s, None)?;
        Ok((s.drain.t_ns.len(), format!("{frame:?}"), s))
    }

    // Derivation: a gap of 60 s drains a tick row a second from each of 4 live tracks, 60 * 4 =
    // 240 rows (`GAP_TICK_ROWS` each); with one update of each track at the cutoff, 4 more:
    // 244. A table of exactly that many rows takes the frame; one fewer is drawn as the raw
    // picture, with the output lost counted, never half applied. The sizing function adds the update
    // rows a cutoff can carry (8,192), above both.
    // Mutation killed: `>` to `>=` in the output-lost test, a tick count other than 60.
    // REQ: OA-REG-061
    #[test]
    fn a_sixty_second_gap_fits_a_table_of_exactly_its_rows_and_one_fewer_is_refused() {
        for (reports, rows) in [(0u32, 240usize), (1, 244)] {
            assert_eq!(rows_of_the_gap_frame(4096, reports), Ok(rows));
            assert_eq!(rows_of_the_gap_frame(rows, reports), Ok(rows));
            // One row fewer than the frame needs: the output cannot be built, and the frame is the
            // raw picture (OA-DSP-146), not the end of the session.
            let (_, text, s) =
                gap_frame_session(rows - 1, reports, true).expect("a frame, drawn raw");
            assert!(text.contains("Withheld(TrackingFailed)"), "{text}");
            let raw = s.raw.counts();
            assert_eq!((raw.build_faults, raw.enters), (1, 1));
            let entry = s.raw.log().last().expect("logged");
            assert_eq!(
                entry.cause,
                crate::raw_fallback::RawFallbackCause::OutputUnbuildable
            );
            assert_eq!(entry.error, Some("tracker output lost work"));
            assert!(rows <= gap_drain_rows(4));
        }
        assert_eq!(GAP_TICK_ROWS, 60);
    }

    // The table keeps only the rows of the frame's own time: of a 60 s gap with no report, the 4
    // tick rows at the cutoff; with one report of each aircraft, those and the 4 update rows. The
    // frame is the same text as when the table kept all the gap's rows (240, and 244 with the
    // updates), a table of exactly the kept rows takes it, and 8 is the least table the session's
    // ordinary frames take (4 tick rows and 4 update rows each).
    // Mutation killed: the keep time one nanosecond off, `<` to `<=` in the push.
    // REQ: OA-REG-061
    #[test]
    fn a_sixty_second_gap_needs_only_the_rows_of_its_own_time_and_gives_the_same_frame() {
        for (reports, kept_all, rows) in [(0u32, 240usize, 4usize), (1, 244, 8)] {
            let (all, oracle) = gap_frame(4096, reports, true).expect("oracle frame");
            assert_eq!(all, kept_all);
            let (held, text) = gap_frame(4096, reports, false).expect("frame");
            assert_eq!(held, rows, "reports {reports}");
            assert_eq!(text, oracle, "reports {reports}");
            assert_eq!(gap_frame(8, reports, false).map(|r| r.1), Ok(oracle));
        }
        assert_eq!(frame_drain_rows(4), 4 + MAX_OFFLINE_RECEIPT_ROWS);
        assert_eq!(frame_drain_rows(12_288), 20_480);
    }

    // Derivation: the tracker's log of ended tracks is emptied after each frame's reading. Three
    // aircraft are confirmed; two stop reporting and are dropped at 60 s, the third at 120 s.
    // The log holds the drop in the frame it happens and is empty after it, so its room is for one
    // frame's ends; the drops are all counted (3), never lost with the log.
    // REQ: OA-REG-039
    #[test]
    fn the_log_of_ended_tracks_is_emptied_after_every_frame_and_every_drop_is_counted() {
        let mut s = gap_session(4, 4096);
        for t_s in 1..=3 {
            loss_frame(&mut s, t_s, &[(0, 1), (1, 1), (2, 1)]);
        }
        let mut dropped = 0;
        let mut logged_at_some_frame = false;
        for t_s in 4..=130 {
            let reports: &[(u32, u32)] = if t_s <= 60 { &[(0, 1)] } else { &[] };
            let frame = loss_frame(&mut s, t_s, reports);
            dropped += frame.track_loss.tracks_dropped;
            logged_at_some_frame |= frame.track_loss.tracks_dropped > 0;
            assert!(
                oa_track::tracker_log(&s.tracker).addr.is_empty(),
                "second {t_s}"
            );
        }
        assert!(logged_at_some_frame);
        assert_eq!(dropped, 3);
        assert_eq!(oa_track::tracker_log(&s.tracker).overflow, 0);
    }

    // The tracker's log is sized for one frame's ends (`tracker_log_capacity`): at least the
    // tracks live and the updates one cutoff can start, and never more than the output table.
    // REQ: OA-REG-061
    #[test]
    fn the_tracker_log_capacity_is_one_frames_ends_and_never_above_the_output_table() {
        for (tracks, drain, want) in [
            (12_288usize, 745_472usize, 20_480usize),
            (12_288, 20_480, 20_480),
            (32, 4_096, 4_096),
            (4_096, 262_144, 12_288),
            (10, 8_202, 8_202),
            (10, 8_203, 8_202),
            (10, 8_201, 8_201),
        ] {
            assert_eq!(
                tracker_log_capacity(tracks, drain),
                want,
                "{tracks} {drain}"
            );
        }
        let profile = crate::runtime::RegionalRunProfile::scale_tracks().surveillance;
        assert_eq!(tracker_config_for_profile(profile).log_capacity, 20_480);
        assert_eq!(tracker_config_for_profile(profile).out_capacity, 20_480);
        assert_eq!(
            tracker_config_for_profile(DEFAULT_SURVEILLANCE_PROFILE).log_capacity,
            MAX_DRAIN_ROWS
        );
    }
    // The frame's scratch buffers are emptied for the next frame as a new set is: no rows, no
    // overflow count, the same room.
    // The callsign rows behave as the map they replaced: insert in any order, a later insert of an
    // address replaces the callsign, a lookup finds exactly what was inserted. Mutation killed: a
    // wrong order test in `insert` (a descending run would then be unsorted), the replace branch,
    // and the search key.
    // REQ: OA-REG-081
    #[test]
    fn the_callsign_rows_equal_the_map_they_replaced_for_any_insert_order() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..200u32 {
            let mut rows = CaNames::new();
            let mut map: BTreeMap<u32, [u8; 8]> = BTreeMap::new();
            for _ in 0..(round % 40) {
                let address = (next() % 64) as u32;
                let callsign = [(next() % 250) as u8 + 1; 8];
                rows.insert(address, callsign);
                map.insert(address, callsign);
            }
            assert_eq!(
                rows.rows,
                map.iter().map(|(a, c)| (*a, *c)).collect::<Vec<_>>()
            );
            for address in 0..70u32 {
                assert_eq!(rows.get(&address), map.get(&address), "address {address}");
            }
        }
        let mut descending = CaNames::new();
        for address in [9u32, 5, 7, 5] {
            descending.insert(address, [address as u8; 8]);
        }
        assert_eq!(
            descending.rows,
            [(5, [5; 8]), (7, [7; 8]), (9, [9; 8])],
            "ascending, one row an address"
        );
    }

    // A frame refills the callsign buffer where it lies: the same room and address after a second
    // fill of the same size, and only the tracks whose callsign evidence is from their newest
    // report are in it. Mutation killed: building a new buffer, and dropping the source-time test.
    // REQ: OA-REG-081
    #[test]
    fn a_frame_refills_the_callsign_rows_in_place_with_current_evidence_only() {
        let mut s = surveillance_new_with_profile(
            test_model(),
            test_config(100.0),
            DEFAULT_SURVEILLANCE_PROFILE,
        )
        .expect("session");
        let evidence = |source_ns| TrackCallsignEvidence {
            callsign: *b"ABC123  ",
            source_ns,
        };
        s.track_callsigns.insert(7, evidence(10));
        s.track_callsigns.insert(8, evidence(20));
        let track = |address, newest_source_ns| ObservedTrack {
            state_ns: 0,
            newest_source_ns,
            address,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft: 0,
            vertical_rate_fpm: 0,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        };
        let tracks = [track(7, 10), track(8, 21), track(9, 10)];
        let mut names = CaNames::new();
        current_callsigns_into(&mut names, &s, &tracks);
        assert_eq!(names.rows, [(7, *b"ABC123  ")]);
        names.rows.reserve(32);
        let at = names.rows.as_ptr();
        current_callsigns_into(&mut names, &s, &tracks);
        assert_eq!((names.rows.as_ptr(), names.rows.len()), (at, 1));
    }

    // The marks buffer of a declutter pass is the one the last frame kept: emptied, same room.
    // Mutation killed: starting from a new vector, and keeping a new one.
    // REQ: OA-REG-081
    #[test]
    fn the_declutter_marks_buffer_is_kept_between_frames_and_starts_empty() {
        let mut grid = BlockGrid::new(4, 64, 64, BLOCK_GRID_TEXT_ENTRIES).expect("grid");
        grid.spare_marks = Vec::with_capacity(16);
        grid.spare_marks.push((1, 2));
        let at = grid.spare_marks.as_ptr();
        let mut counts = BlockCounts {
            not_placed: 5,
            decluttered: 6,
            unplaced_marks: vec![(9, 9)],
        };
        begin_counts(&mut counts, &mut grid);
        assert_eq!((counts.not_placed, counts.decluttered), (0, 0));
        assert!(counts.unplaced_marks.is_empty() && grid.spare_marks.capacity() == 0);
        assert_eq!(counts.unplaced_marks.as_ptr(), at);
        counts.unplaced_marks.push((3, 4));
        keep_marks(&mut counts, &mut grid);
        assert_eq!(grid.spare_marks, [(3, 4)]);
        assert_eq!(grid.spare_marks.as_ptr(), at);
        assert!(counts.unplaced_marks.is_empty());
    }

    // The symbol boxes of a pass are listed in the buffer the pass before left, so a pass allocates
    // none, and they are the symbols' boxes.
    // REQ: OA-REG-061, OA-REG-064
    #[test]
    fn the_symbol_boxes_of_a_pass_are_listed_in_the_buffer_the_last_pass_kept() {
        let mut scene = index_scene(5, 12, (100, 150, 600, 450), 0, 0);
        let projection = block_projection();
        let mut grid = BlockGrid::new(
            targets_columns(&scene.set).addr.len(),
            projection.width,
            projection.height,
            BLOCK_GRID_TEXT_ENTRIES,
        )
        .expect("grid");
        let mut groups = Vec::new();
        let mut seen = Vec::new();
        for _ in 0..2 {
            let mut counts = BlockCounts::default();
            let spans = spans_by_pitch(&scene.list, &projection, &targets_columns(&scene.set));
            declutter_blocks(
                &mut scene.list,
                &BlockPass {
                    projection: &projection,
                    targets: &targets_columns(&scene.set),
                    symbol_only: &[],
                    spans: &spans,
                    obstacle_start: None,
                    keep_out: (0, 0),
                },
                &mut groups,
                &mut counts,
                &mut grid,
            )
            .expect("declutter pass");
            let want: Vec<_> = groups.iter().map(|g| symbol_bounds(g.center)).collect();
            assert_eq!(grid.spare_symbols, want);
            seen.push(grid.spare_symbols.as_ptr());
        }
        assert_eq!(seen[0], seen[1]);
    }

    // A second pass of a frame starts from the room the first grew, not from an empty buffer.
    // REQ: OA-REG-061, OA-REG-064
    #[test]
    fn a_later_pass_of_a_frame_keeps_the_marks_buffer_the_pass_before_grew() {
        let mut grid = BlockGrid::new(4, 64, 64, BLOCK_GRID_TEXT_ENTRIES).expect("grid");
        let mut counts = BlockCounts {
            not_placed: 3,
            decluttered: 4,
            unplaced_marks: Vec::with_capacity(32),
        };
        counts.unplaced_marks.push((7, 7));
        let at = counts.unplaced_marks.as_ptr();
        begin_counts(&mut counts, &mut grid);
        assert!(counts.unplaced_marks.is_empty());
        assert_eq!(counts.unplaced_marks.as_ptr(), at);
        assert_eq!((counts.not_placed, counts.decluttered), (0, 0));
        // The spare is kept when it has the most room.
        grid.spare_marks = Vec::with_capacity(64);
        let spare = grid.spare_marks.as_ptr();
        begin_counts(&mut counts, &mut grid);
        assert_eq!(counts.unplaced_marks.as_ptr(), spare);
    }

    // REQ: OA-REG-061, OA-REG-064
    #[test]
    fn the_frame_scratch_is_cleared_to_a_new_ones_state_and_keeps_its_room() {
        let mut scratch = FrameScratch::new(4);
        let snapshot_at = scratch.snapshot.t_ns.as_ptr();
        let ca_at = scratch.ca_rows.as_ptr();
        scratch.snapshot.overflow = 3;
        scratch.snapshot.t_ns.push(1);
        scratch.ca_rows.push(CaTrack {
            lat_deg: 0.0,
            lon_deg: 0.0,
            addr: 1,
            vel_east_mps: 0.0,
            vel_north_mps: 0.0,
            r95_m: 0.0,
            alt_ft: 0.0,
            vrate_fpm: 0.0,
            flags: 0,
            ground: 0,
            alt_age_ds: 0,
            bound_fpm: 0,
            report_rate_q4: oa_ca::NO_REPORT_RATE,
        });
        scratch.clear();
        let fresh = FrameScratch::new(4);
        assert_eq!(scratch.snapshot, fresh.snapshot);
        assert!(scratch.ca_rows.is_empty() && scratch.msaw_rows.is_empty());
        assert_eq!(scratch.snapshot.t_ns.as_ptr(), snapshot_at);
        assert_eq!(scratch.ca_rows.as_ptr(), ca_at);
        assert_eq!(scratch.ca_rows.capacity(), fresh.ca_rows.capacity());
    }

    // The display list is reserved only for a profile that draws: an analysis-only session holds
    // none (every column empty and unreserved), and one that draws keeps its map, traffic and
    // alert reservation. Mutation killed: reserving the list when the scope is not drawn.
    // REQ: OA-REG-061
    #[test]
    fn the_display_list_is_reserved_only_when_the_scope_is_drawn() {
        let session = |render_scope: bool| {
            let profile = SurveillanceProfile {
                render_scope,
                ..DEFAULT_SURVEILLANCE_PROFILE
            };
            surveillance_new_with_profile(test_model(), test_config(100.0), profile)
                .expect("session")
        };
        let off = session(false);
        let caps = off.scope.list.caps;
        assert_eq!(
            (
                caps.lines,
                caps.rects,
                caps.circles,
                caps.polylines,
                caps.poly_vertices
            ),
            (0, 0, 0, 0, 0)
        );
        assert_eq!((caps.texts, caps.text_bytes), (0, 0));
        assert_eq!(off.scope.list.texts.x.capacity(), 0);
        assert_eq!(off.scope.list.lines.x0.capacity(), 0);
        let on = session(true).scope.list.caps;
        assert!(
            on.lines > 0 && on.rects > 0 && on.circles > 0 && on.texts > 0 && on.text_bytes > 0
        );
    }

    // The session's scope path and the standalone conversion agree on the flag and the age of
    // every target: fresh, old, 99+ and unknown (no time, or a time after the frame).
    // REQ: OA-DSP-099
    #[test]
    fn the_session_and_the_standalone_conversion_give_the_same_measurement_marks() {
        use oa_scope_replay::rows::{targets_at, DEFAULT_CONVERT};
        const S: i64 = 1_000_000_000;
        let now = 1_000 * S;
        // (address, newest measurement time): fresh, old 45 s, 150 s, none, after the frame.
        let cases: [(u32, i64); 5] = [
            (0x10, now - S),
            (0x11, now - 45 * S),
            (0x12, now - 150 * S),
            (0x13, 0),
            (0x14, now + S),
        ];
        let mut snapshot = output_new(8);
        let mut tracks = Vec::new();
        for (k, &(address, measured_ns)) in (0..).zip(&cases) {
            let mut row = rate_row(O_HAS_ALT, 0.0, 1.0);
            row.t_ns = now;
            row.addr = address;
            row.lat_e7 = 410_000_000 + 2_000_000 * k;
            row.lon_e7 = -870_000_000;
            oa_track::output_push(&mut snapshot, &row);
            tracks.push(ObservedTrack {
                state_ns: now,
                newest_source_ns: measured_ns,
                address,
                lat_e7: row.lat_e7,
                lon_e7: row.lon_e7,
                altitude_ft: 5_000,
                vertical_rate_fpm: 0,
                east_mmps: 0,
                north_mmps: 0,
                r95_mm: 10_000,
            });
        }
        let mut s = new_surveillance();
        render_scope_frame(
            &mut s,
            ScopeRenderContext {
                time_ns: now,
                include_surveillance: true,
                ownership: None,
                snapshot: &snapshot,
                tracks: &tracks,
                ca_presented: &[],
                ca_suppressed_open: &[],
                ca_clamped: &[],
                feeds: &[],
                traffic_block_policies: None,
                altitude_marks: &[],
                msaw: None,
            },
        )
        .expect("scope frame");
        let session = targets_columns(&s.scope.set);
        // The standalone path: the same rows, the measurement times as its own column.
        let measured: Vec<i64> = cases.iter().map(|c| c.1).collect();
        let mut buf = ColumnBuf::default();
        let mut cols = row_columns(&snapshot, &mut buf);
        cols.meas_ns = Some(&measured);
        let mut store = RowStore::default();
        store_add(&mut store, &cols, now).expect("rows");
        assert_eq!(store_finish(&mut store), 0);
        let mut set = oa_display::core::traffic::targets_new(8).expect("set");
        targets_at(
            &store,
            &Callsigns::default(),
            now,
            &DEFAULT_CONVERT,
            &s.scope.view.proj,
            &mut set,
        );
        let standalone = targets_columns(&set);
        assert_eq!(session.addr, standalone.addr);
        assert_eq!(session.flags, standalone.flags);
        assert_eq!(session.meas_age_s, standalone.meas_age_s);
        use oa_display::core::traffic::{
            MEAS_AGE_99_PLUS, T_MEASUREMENT_AGE_UNKNOWN, T_MEASUREMENT_OLD,
        };
        assert_eq!(
            session
                .flags
                .iter()
                .map(|f| f & (T_MEASUREMENT_OLD | T_MEASUREMENT_AGE_UNKNOWN))
                .collect::<Vec<_>>(),
            [
                0,
                T_MEASUREMENT_OLD,
                T_MEASUREMENT_OLD,
                T_MEASUREMENT_AGE_UNKNOWN,
                T_MEASUREMENT_AGE_UNKNOWN
            ]
        );
        assert_eq!(session.meas_age_s, [0, 45, MEAS_AGE_99_PLUS, 0, 0]);
    }

    // A row with the tracker's code-conflict flag (512, above the low byte) or its radars-split flag
    // (1024) reaches the session's scope as the two-aircraft tag on its own row, and a row without
    // either does not. The session does not run radar fusion yet, so none of its live rows carries
    // either flag today (the rows of a fusion do, the radars-split detector being on in every
    // one); the mapping is in place.
    // REQ: OA-DSP-131
    #[test]
    fn a_code_conflict_row_shows_the_two_aircraft_tag_on_the_session_scope() {
        const S: i64 = 1_000_000_000;
        let now = 1_000 * S;
        let mut snapshot = output_new(8);
        let mut tracks = Vec::new();
        for (k, &(address, flags)) in (0..).zip(&[
            (0x20_u32, 0_u16),
            (0x21, oa_track::O_CODE_CONFLICT),
            (0x22, oa_track::O_RADARS_SPLIT),
        ]) {
            let mut row = rate_row(O_HAS_ALT | flags, 0.0, 1.0);
            row.t_ns = now;
            row.addr = address;
            row.lat_e7 = 410_000_000 + 2_000_000 * k;
            row.lon_e7 = -870_000_000;
            oa_track::output_push(&mut snapshot, &row);
            tracks.push(ObservedTrack {
                state_ns: now,
                newest_source_ns: now - S,
                address,
                lat_e7: row.lat_e7,
                lon_e7: row.lon_e7,
                altitude_ft: 5_000,
                vertical_rate_fpm: 0,
                east_mmps: 0,
                north_mmps: 0,
                r95_mm: 10_000,
            });
        }
        let mut s = new_surveillance();
        render_scope_frame(
            &mut s,
            ScopeRenderContext {
                time_ns: now,
                include_surveillance: true,
                ownership: None,
                snapshot: &snapshot,
                tracks: &tracks,
                ca_presented: &[],
                ca_suppressed_open: &[],
                ca_clamped: &[],
                feeds: &[],
                traffic_block_policies: None,
                altitude_marks: &[],
                msaw: None,
            },
        )
        .expect("scope frame");
        let shown = targets_columns(&s.scope.set);
        assert_eq!(shown.addr, [0x20, 0x21, 0x22]);
        assert_eq!(
            shown.flags[0] & oa_display::core::traffic::T_TWO_AIRCRAFT,
            0
        );
        assert_eq!(
            shown.flags[1] & oa_display::core::traffic::T_TWO_AIRCRAFT,
            oa_display::core::traffic::T_TWO_AIRCRAFT
        );
        assert_eq!(
            shown.flags[2] & oa_display::core::traffic::T_TWO_AIRCRAFT,
            oa_display::core::traffic::T_TWO_AIRCRAFT
        );
        assert_eq!(rows_equal(&s, "2AC?"), 2);
    }

    /// The text of every data-block row of the scope list.
    fn scope_block_rows(s: &Surveillance) -> Vec<String> {
        (0..s.scope.list.texts.layer.len())
            .filter(|&row| s.scope.list.texts.layer[row] == LAYER_BLOCK)
            .map(|row| text_at(&s.scope.list, row).to_owned())
            .collect()
    }

    fn rows_equal(s: &Surveillance, tag: &str) -> usize {
        scope_block_rows(s)
            .iter()
            .filter(|row| row.as_str() == tag)
            .count()
    }

    /// One frame at `time` with both aircraft of a conflict pair reported.
    fn pair_frame_at(s: &mut Surveillance, time: i64) -> SurveillanceFrame {
        surveillance_begin(s, time).expect("begin pair scan");
        for address in [0x123456, 0x123457] {
            let mut event = position(time, time, address, u64::try_from(time).unwrap());
            event.identity.flight_gufi = u128::from(address);
            surveillance_event(s, &event).expect("position is admitted");
        }
        surveillance_finish(s, None).expect("pair frame is rendered")
    }

    // Both aircraft of an open conflict alert carry `CA` over the block; it flashes at 1 Hz from
    // the frame time (frames are whole seconds, so on at one frame and off at the next) and, with
    // no acknowledge input in the session, stays for as long as the alert is open.
    // Mutation killed: no tag, a tag on one aircraft, a tag that does not flash by frame time.
    // REQ: OA-DSP-101
    #[test]
    fn both_aircraft_of_an_open_conflict_alert_carry_a_flashing_ca_tag() {
        let mut s = new_surveillance();
        pair_frame_at(&mut s, SECOND_NS);
        let on = pair_frame_at(&mut s, 2 * SECOND_NS);
        assert_eq!(on.ca_open.len(), 1, "the pair is in conflict");
        assert_eq!(on.traffic_stats.map(|t| t.alert_tags), Some(2));
        assert_eq!(rows_equal(&s, "CA"), 2);
        let off = pair_frame_at(&mut s, 3 * SECOND_NS);
        assert_eq!(off.ca_open.len(), 1, "still open");
        assert_eq!(off.traffic_stats.map(|t| t.alert_tags), Some(0));
        assert_eq!(rows_equal(&s, "CA"), 0);
        let on_again = pair_frame_at(&mut s, 4 * SECOND_NS);
        assert_eq!(on_again.traffic_stats.map(|t| t.alert_tags), Some(2));
        assert_eq!(rows_equal(&s, "CA"), 2);
    }

    // A terrain warning puts `LA` on its aircraft, flashing with the frame time, and no `CA`.
    // REQ: OA-DSP-101
    #[test]
    fn an_open_terrain_warning_carries_a_flashing_la_tag() -> Result<(), String> {
        let mut s = loss_session(8);
        let mut seen = Vec::new();
        for step in 1..=60i64 {
            let time = step * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let mut event = position_with(
                time,
                0x0010_0001,
                u64::try_from(step).map_err(|_| "step")?,
                -870_000_000,
                0,
                Some(1_500 - 10 * i32::try_from(step).map_err(|_| "step")?),
            );
            if let EventKind::Position {
                vertical_rate_fpm, ..
            } = &mut event.kind
            {
                *vertical_rate_fpm = Some(-600);
            }
            surveillance_event(&mut s, &event)?;
            let frame = surveillance_finish(&mut s, None)?;
            let open = frame.msaw.as_ref().map_or(0, |m| m.open.len());
            let tags = frame.traffic_stats.map_or(0, |t| t.alert_tags);
            seen.push((open, tags, rows_equal(&s, "LA"), rows_equal(&s, "CA")));
        }
        assert!(seen.iter().any(|r| r.0 == 1), "a warning opens: {seen:?}");
        assert!(
            seen.iter()
                .filter(|r| r.0 == 1)
                .all(|r| usize::try_from(r.1) == Ok(r.2) && r.1 <= 1 && r.3 == 0),
            "the tag is `LA` only: {seen:?}"
        );
        assert!(seen.iter().any(|r| r.0 == 1 && r.2 == 1), "shown: {seen:?}");
        assert!(
            seen.iter().any(|r| r.0 == 1 && r.2 == 0),
            "flashed off: {seen:?}"
        );
        Ok(())
    }

    /// One aircraft level at FL300 over four frames with `assigned` as its flight's altitude; the
    /// data-block rows of the last frame.
    fn level_flight_rows(assigned: Option<i32>) -> Result<Vec<String>, String> {
        use oa_display::core::traffic::{TrafficBlockDetail, TrafficBlockPolicy};
        let mut s = new_surveillance();
        let mut selector = |track: &ObservedTrack, _| {
            Ok(TrafficBlockPolicy {
                address: track.address,
                detail: TrafficBlockDetail::AltitudeOnly,
                flight_callsign: None,
                ground: oa_display::core::traffic::TrafficGround::NotReported,
                flight_plan_in_doubt: false,
                assigned_ft: assigned,
                interim_ft: None,
                owner_unit: None,
            })
        };
        for step in 1..=4i64 {
            let time = step * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let event = position_with(
                time,
                0x123456,
                u64::try_from(step).map_err(|_| "step")?,
                -870_000_000,
                10_000,
                Some(30_000),
            );
            surveillance_event(&mut s, &event)?;
            surveillance_finish_with_traffic_policy_and_track_period(
                &mut s,
                None,
                true,
                None,
                &mut selector,
                SECOND_NS,
            )?;
        }
        Ok(scope_block_rows(&s))
    }

    // The altitude line takes the ERAM form of the flight view's assigned altitude: a level
    // flight at its assignment reads `300C`; with no view the line is the plain altitude.
    // Mutation killed: the assigned altitude not reaching the scope build.
    // REQ: OA-DSP-103
    #[test]
    fn an_assigned_altitude_shows_in_the_altitude_line_form() -> Result<(), String> {
        let plain = level_flight_rows(None)?;
        let assigned = level_flight_rows(Some(30_000))?;
        assert!(plain.iter().any(|row| row == "300"), "{plain:?}");
        assert!(plain.iter().all(|row| row != "300C"), "{plain:?}");
        assert!(assigned.iter().any(|row| row == "300C"), "{assigned:?}");
        Ok(())
    }

    // With no open alert and no flight view the scope has no tag and the line is as it was.
    // REQ: OA-DSP-101, OA-DSP-103
    #[test]
    fn no_alerts_and_no_flight_views_give_no_tags_and_no_altitude_form() -> Result<(), String> {
        let mut s = new_surveillance();
        let mut last = None;
        for step in 1..=3i64 {
            let time = step * SECOND_NS;
            surveillance_begin(&mut s, time)?;
            let event = position_with(
                time,
                0x123456,
                u64::try_from(step).map_err(|_| "step")?,
                -870_000_000,
                10_000,
                Some(30_000),
            );
            surveillance_event(&mut s, &event)?;
            last = Some(surveillance_finish(&mut s, None)?);
        }
        let frame = last.ok_or("no frame")?;
        assert!(frame.ca_open.is_empty());
        assert_eq!(frame.traffic_stats.map(|t| t.alert_tags), Some(0));
        let rows = scope_block_rows(&s);
        assert!(!rows.is_empty(), "the block is drawn");
        assert!(rows
            .iter()
            .all(|row| row != "CA" && row != "LA" && row != "300C"));
        Ok(())
    }

    // ---- First-report symbols: display only, never seen by the tracker or the alert nets. ----

    /// One report of `address` at its own place, so no two aircraft conflict unless asked to.
    fn first_report_event(second: i64, address: u32, conflicting: bool) -> NormalizedEvent {
        let time = second * SECOND_NS;
        let mut event = position(time, time, address, u64::try_from(second).unwrap() * 100);
        if !conflicting {
            if let EventKind::Position { latitude_e7, .. } = &mut event.kind {
                *latitude_e7 += i32::try_from(address % 1000).unwrap() * 20_000;
            }
        }
        event
    }

    /// The same scripted session, with the symbols on or off: two aircraft in conflict from
    /// second 1, one that reports once (never confirmed), and one that reports at 3 s and 5 s.
    fn first_report_session(enabled: bool, render: bool) -> Result<Vec<SurveillanceFrame>, String> {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.render_scope = render;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)?;
        surveillance_set_first_reports(&mut s, enabled);
        let mut frames = Vec::new();
        for second in 1..=8i64 {
            surveillance_begin(&mut s, second * SECOND_NS)?;
            for address in [0x123456u32, 0x123457] {
                surveillance_event(&mut s, &first_report_event(second, address, true))?;
            }
            if second == 3 {
                surveillance_event(&mut s, &first_report_event(second, 0x200001, false))?;
            }
            if second == 3 || second == 5 {
                surveillance_event(&mut s, &first_report_event(second, 0x200002, false))?;
            }
            frames.push(surveillance_finish(&mut s, None)?);
        }
        Ok(frames)
    }

    /// Everything the tracker and the alert nets produced, as text: nothing the symbols may change.
    fn alert_side(frame: &SurveillanceFrame) -> String {
        format!(
            "{:?}",
            (
                (frame.time_ns, &frame.tracks, &frame.flags),
                (&frame.ca_open, &frame.ca_closed, &frame.ca_altitude_lost),
                (&frame.ca_suppressed, frame.ca_suppressed_overflow),
                (&frame.ca_stats, &frame.msaw),
                (&frame.tracker_stats, &frame.track_loss),
                frame.tentative_tracks,
            )
        )
    }

    // The key proof: the same session with the symbols on and off gives byte-identical tracker,
    // conflict-alert and terrain-warning output; with no scope drawn the frame digest is the
    // alert projection digest, and it is identical too. Only the raster differs, and only in
    // the frames that show a symbol.
    // REQ: OA-REG-075
    #[test]
    fn first_report_symbols_leave_every_alert_output_byte_identical() -> Result<(), String> {
        let on = first_report_session(true, true)?;
        let off = first_report_session(false, true)?;
        let on_digest_only = first_report_session(true, false)?;
        let off_digest_only = first_report_session(false, false)?;
        assert!(
            on.iter().any(|f| !f.ca_open.is_empty()),
            "the session must alert"
        );
        let mut differing = 0;
        for (((a, b), c), d) in on
            .iter()
            .zip(&off)
            .zip(&on_digest_only)
            .zip(&off_digest_only)
        {
            assert_eq!(alert_side(a), alert_side(b));
            assert_eq!(a.warnings, b.warnings);
            assert_eq!(alert_side(c), alert_side(d));
            assert_eq!(alert_side(a), alert_side(c));
            assert_eq!(c.frame_sha256, d.frame_sha256);
            assert_eq!(c.first_reports.shown, 0);
            assert_eq!(b.first_reports.shown, 0);
            // A symbol under the opaque safety banner is drawn and counted but covered.
            let banner = a
                .safety_stats
                .as_ref()
                .is_some_and(|stats| stats.banner_lines != 0);
            if !banner {
                assert_eq!(
                    a.first_reports.shown != 0,
                    a.frame_sha256 != b.frame_sha256,
                    "{} shown, frame at {}",
                    a.first_reports.shown,
                    a.time_ns
                );
            }
            differing += u32::from(a.frame_sha256 != b.frame_sha256);
        }
        assert!(differing > 0);
        Ok(())
    }

    // The plain symbol shows on the first report, not before; the confirming report replaces it,
    // so the frame of the confirmation is the frame with the feature off.
    // REQ: OA-REG-075
    #[test]
    fn first_report_symbol_shows_then_the_confirmed_track_replaces_it() -> Result<(), String> {
        let on = first_report_session(true, true)?;
        let off = first_report_session(false, true)?;
        // Second 3: two unconfirmed aircraft report first (0x200001 and 0x200002).
        assert_eq!(on[2].first_reports.shown, 2);
        assert_ne!(on[2].frame_sha256, off[2].frame_sha256);
        // Second 4: nothing new; both still held unconfirmed.
        assert_eq!(on[3].first_reports.shown, 2);
        // Second 5: 0x200002 confirms; its symbol is gone, the other stays.
        assert_eq!(on[4].first_reports.shown, 1);
        assert!(on[4].tracks.iter().any(|t| t.address == 0x200002));
        assert!(on[4].tracks.iter().all(|t| t.address != 0x200001));
        Ok(())
    }

    // A first report that never gets a second expires at the fixed lifetime, is counted, and is
    // left unshown.
    // REQ: OA-REG-075
    #[test]
    fn unconfirmed_first_report_expires_counted_and_unshown() -> Result<(), String> {
        let mut s = new_surveillance();
        let mut frames = Vec::new();
        for second in [1i64, 30, 61, 62, 63] {
            surveillance_begin(&mut s, second * SECOND_NS)?;
            if second == 1 {
                surveillance_event(&mut s, &first_report_event(second, 0x0100_0001, false))?;
            }
            frames.push(surveillance_finish(&mut s, None)?);
        }
        assert_eq!(frames[0].first_reports.shown, 1);
        assert_eq!(frames[1].first_reports.shown, 1);
        assert_eq!(frames[1].first_reports.expired, 0);
        // 60 s old at second 61 is the limit itself: still shown; older is expired.
        assert_eq!(frames[2].first_reports.shown, 1);
        assert_eq!(frames[3].first_reports.shown, 0);
        assert_eq!(frames[3].first_reports.expired, 1);
        assert_eq!(frames[4].first_reports.expired, 1);
        assert!(frames[4].tracks.is_empty());
        Ok(())
    }

    // A frame that withholds surveillance draws no first-report symbol, though the report is held;
    // the next frame that shows surveillance draws it.
    // REQ: OA-REG-075
    #[test]
    fn a_frame_that_withholds_surveillance_draws_no_first_report() -> Result<(), String> {
        let mut s = new_surveillance();
        for (second, shown) in [(1i64, false), (2, true)] {
            surveillance_begin(&mut s, second * SECOND_NS)?;
            if second == 1 {
                surveillance_event(&mut s, &first_report_event(second, 0x0010_0001, false))?;
            }
            let withheld =
                (!shown).then_some(ProductUnavailableReason::OperatorSelectedFlightDataOnly);
            let frame = surveillance_finish_with_visibility(&mut s, None, shown, withheld)?;
            assert_eq!(frame.first_reports.shown, u32::from(shown));
            assert_eq!(s.first_reports.len(), 1);
        }
        Ok(())
    }

    // Only a report that starts a track, or restarts one after an implausible or late second report,
    // is a first report; only a confirmation drops the one held.
    // REQ: OA-REG-075
    #[test]
    fn a_first_report_is_held_for_a_start_or_restart_and_dropped_on_confirmation() {
        let at = (410_000_000, -870_000_000);
        let event = first_report_event(1, 7, true);
        // Every counter stands at 5 before the report, so an equal counter is not a rise.
        let before = TrackerStats {
            started: 5,
            confirmed: 5,
            init_implausible: 5,
            init_window_expired: 5,
            ..TrackerStats::default()
        };
        let raised = |change: fn(&mut TrackerStats)| {
            let mut after = before;
            change(&mut after);
            after
        };
        type Rise = fn(&mut TrackerStats);
        let rises: [(Rise, bool); 5] = [
            (|_| {}, false),
            (|a| a.started += 1, true),
            (|a| a.init_implausible += 1, true),
            (|a| a.init_window_expired += 1, true),
            (|a| a.confirmed += 1, false),
        ];
        for (index, (change, held)) in rises.into_iter().enumerate() {
            let mut s = new_surveillance();
            note_first_report(&mut s, &event, at, &before, &raised(change));
            assert_eq!(s.first_reports.contains_key(&7), held, "case {index}");
        }
        let mut s = new_surveillance();
        note_first_report(&mut s, &event, at, &before, &raised(|a| a.started += 1));
        note_first_report(&mut s, &event, at, &before, &before);
        assert_eq!(s.first_reports.len(), 1, "an ordinary update keeps it");
        note_first_report(&mut s, &event, at, &before, &raised(|a| a.confirmed += 1));
        assert!(s.first_reports.is_empty(), "a confirmation drops it");
    }

    // Turning the symbols on keeps the reports held; turning them off drops them.
    // REQ: OA-REG-075
    #[test]
    fn turning_first_reports_off_drops_them_and_on_keeps_them() -> Result<(), String> {
        let mut s = new_surveillance();
        surveillance_begin(&mut s, SECOND_NS)?;
        surveillance_event(&mut s, &first_report_event(1, 0x0010_0001, false))?;
        surveillance_set_first_reports(&mut s, true);
        assert_eq!(s.first_reports.len(), 1);
        surveillance_set_first_reports(&mut s, false);
        assert!(s.first_reports.is_empty());
        Ok(())
    }

    // A symbol is drawn on every edge of the scope and one unit past none of them.
    // REQ: OA-REG-075
    #[test]
    fn a_first_report_is_on_the_scope_up_to_and_including_each_edge() {
        let rect = (0, 320, 1_599, 1_279);
        for point in [
            (0, 320),
            (1_599, 1_279),
            (0, 1_279),
            (1_599, 320),
            (800, 800),
        ] {
            assert!(on_scope(rect, point), "{point:?}");
        }
        for point in [(-1, 800), (1_600, 800), (800, 319), (800, 1_280)] {
            assert!(!on_scope(rect, point), "{point:?}");
        }
    }

    // The scope's list holds two lines for the first report of every track, beside the alert lines.
    // REQ: OA-REG-075
    #[test]
    fn the_scope_reserves_two_lines_for_every_first_report() {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.max_tracks = 10;
        profile.max_open_alerts = 3;
        let markers = oa_display::core::alert_markers::MAX_ALERT_MARKERS
            * oa_display::core::alert_markers::ALERT_LINES_PER_MARKER;
        assert_eq!(interaction_lines(&profile), 1 + 20 + 3 + 1_024 + markers);
    }

    #[test]
    fn a_map_entry_is_its_key_and_its_value() {
        assert_eq!(address_entry_bytes::<[u8; 24]>(), 28);
    }

    /// One track of `address` at `altitude_ft`, last measured at `second`, for the altitude check.
    fn conformance_track(address: u32, second: i64, altitude_ft: i32) -> ObservedTrack {
        ObservedTrack {
            state_ns: second * SECOND_NS,
            newest_source_ns: second * SECOND_NS,
            address,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft,
            vertical_rate_fpm: 0,
            east_mmps: 0,
            north_mmps: 0,
            r95_mm: 0,
        }
    }

    fn assigned_policy(address: u32) -> TrafficBlockPolicy {
        TrafficBlockPolicy {
            address,
            detail: TrafficBlockDetail::AltitudeOnly,
            flight_callsign: None,
            ground: oa_display::core::traffic::TrafficGround::NotReported,
            flight_plan_in_doubt: false,
            assigned_ft: Some(30_000),
            interim_ft: None,
            owner_unit: None,
        }
    }

    // The decision runs once for each track update: frames that repeat one update neither count it
    // again nor drop the alert. A full table goes on judging the tracks it holds and takes no other.
    // REQ: OA-DSP-118
    #[test]
    fn a_repeated_update_is_not_judged_twice_and_a_full_table_keeps_its_tracks() {
        let mut s = new_surveillance();
        s.profile.max_tracks = 1;
        let policies = [assigned_policy(1), assigned_policy(2)];
        let mut marked = |second: i64, altitude_ft: i32| -> Vec<u32> {
            let tracks = [
                conformance_track(1, second, altitude_ft),
                conformance_track(2, second, altitude_ft),
            ];
            altitude_deviation_marks(&mut s, &tracks, &policies)
                .iter()
                .map(|mark| mark.address)
                .collect()
        };
        // Three level updates over 15 s arm the track.
        assert!(marked(1, 30_000).is_empty());
        assert!(marked(8, 30_000).is_empty());
        assert!(marked(16, 30_000).is_empty());
        for _ in 0..3 {
            assert!(marked(17, 30_500).is_empty(), "one update outside");
        }
        for _ in 0..3 {
            assert_eq!(marked(18, 30_600), [1], "the second update outside");
        }
    }

    // A full table counts the report it cannot hold and never evicts a held aircraft.
    // REQ: OA-REG-075
    #[test]
    fn full_first_report_table_counts_overflow_and_keeps_held_reports() {
        let mut profile = DEFAULT_SURVEILLANCE_PROFILE;
        profile.max_tracks = 1;
        let mut s = surveillance_new_with_profile(test_model(), test_config(100.0), profile)
            .expect("one-track surveillance");
        let before = TrackerStats::default();
        let started = TrackerStats {
            started: 1,
            ..TrackerStats::default()
        };
        let report = |address| first_report_event(1, address, true);
        let at = (410_000_000, -870_000_000);
        note_first_report(&mut s, &report(1), at, &before, &started);
        note_first_report(&mut s, &report(2), at, &before, &started);
        assert_eq!(s.first_reports.len(), 1);
        assert!(s.first_reports.contains_key(&1));
        assert_eq!(s.first_reports_overflow, 1);
        // The held aircraft's own restart replaces its entry rather than counting.
        note_first_report(&mut s, &report(1), at, &before, &started);
        assert_eq!(s.first_reports_overflow, 1);
    }

    mod notice_row_tests;
}

#[cfg(test)]
mod reserved_tables_tests {
    #![allow(clippy::expect_used)]

    /// Every table the surveillance constructor reserves is offered by its visitor: the
    /// conflict-alert and tracker tables, both logs and every column of the drain.
    #[test]
    fn every_reserved_surveillance_table_is_visited() {
        let source = include_str!("surveillance.rs");
        let visitor = source
            .split("impl crate::memory_guard::ReservedTables for Surveillance {")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("visitor");
        for owner in [
            "oa_ca::ca_tables_mut(&mut self.ca)",
            "oa_track::tracker_log_tables_mut(&mut self.tracker)",
            "&mut self.alerts.items",
            "&mut self.events.items",
            "self.separation.visit_tables(visit)",
        ] {
            assert!(visitor.contains(owner), "{owner} is not visited");
        }
        // Every conflict-alert table the constructor reserves is visited from the lent set.
        let ca_source = include_str!("../../../crates/oa-ca/src/state.rs");
        let ca_body = ca_source
            .split("pub fn ca_new(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("ca_new body");
        let mut ca_tables = 0;
        for line in ca_body.lines() {
            if let Some((name, _)) = line.trim().split_once(": table(") {
                ca_tables += 1;
                assert!(
                    visitor.contains(&format!("visit(\"ca.{name}\", tables.{name})")),
                    "ca.{name} is not visited"
                );
            }
        }
        assert_eq!(ca_tables, 14);
        // Every column of the ended-track log.
        let types_source = include_str!("../../../crates/oa-track-core/src/types.rs");
        let log_body = types_source
            .split("pub fn log_new(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("log_new body");
        let mut log_columns = 0;
        for line in log_body.lines() {
            if let Some((name, _)) = line.trim().split_once(": Vec::with_capacity(") {
                log_columns += 1;
                assert!(
                    visitor.contains(&format!("visit(\"tracker.log.{name}\", &mut log.{name})")),
                    "tracker.log.{name} is not visited"
                );
            }
        }
        assert_eq!(log_columns, 6);
        let types = include_str!("../../../crates/oa-track-core/src/types.rs");
        let body = types
            .split("pub fn output_new(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("output_new body");
        let mut columns = 0;
        for line in body.lines() {
            if let Some((name, _)) = line.trim().split_once(": Vec::with_capacity(") {
                columns += 1;
                assert!(
                    visitor.contains(&format!("&mut self.drain.{name})")),
                    "drain column {name} is not visited"
                );
            }
        }
        assert_eq!(columns, 19);
        // The constructor reserves nothing else directly.
        let constructor = source
            .split("pub fn surveillance_new_with_profile_and_ca(")
            .nth(1)
            .and_then(|rest| rest.split("\n}\n").next())
            .expect("constructor");
        let direct = constructor
            .lines()
            .filter(|l| l.contains(": Vec::with_capacity("))
            .count();
        assert_eq!(direct, 0);
    }
}
