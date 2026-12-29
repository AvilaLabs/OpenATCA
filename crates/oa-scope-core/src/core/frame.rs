//! The frame chain (**core**, B1): map, traffic and optional safety indications into one display
//! list, then pixels. Every
//! public function here is core. Every table is allocated once in [`replay_new`]; a frame
//! ([`replay_build`], [`replay_raster`]) allocates nothing: its text is written into a stack
//! buffer. The time text of the frame is an input (the shell formats it).

use crate::core::raw::{
    raw_targets_at_with_after_gap, RawInputError, RawObservationColumns, RawStats,
};
use crate::core::rows::{
    coast_entries_at, convert_check, targets_at, Callsigns, ConvertConfig, ConvertStats, RowStore,
    RowsError, NS_PER_S,
};
use oa_airspace::core::model::Model;
use oa_display::core::coast_list::{
    build_coast_list_at_with, build_coast_list_with, coast_caps, CoastEntry, CoastListStats,
};
use oa_display::core::ctl_tools::ctl_caps;
use oa_display::core::font::{text_width_units, CAP_HEIGHT};
use oa_display::core::list::{
    list_clear, list_more_texts, list_new, push_rect, push_text, DisplayError, DisplayList,
    ListCaps, ALIGN_CENTRE, ALIGN_RIGHT,
};
use oa_display::core::ownership::{
    build_ownership_status_with, ownership_caps, ownership_status_fits_with, OwnershipStatus,
};
use oa_display::core::palette;
use oa_display::core::profile::{TextSizes, TEXT_SIZES_TODAY};
use oa_display::core::raster::{frame_len, FrameSpec, RenderError};
use oa_display::core::raster_cache::{
    raster_scratch_new, rasterize_cached, static_cache_bytes, static_cache_new, static_cache_stats,
    RasterScratch, StaticCache, StaticCacheStats, StaticKey,
};
use oa_display::core::raster_inc::{
    frame_digest_incremental, incremental_counts, incremental_fail_held, incremental_held,
    incremental_hold, incremental_hold_enable, incremental_invalidate, incremental_new,
    incremental_none, incremental_resolve_held, incremental_room, incremental_take,
    rasterize_incremental, Caches, Drawn, Incremental, HELD_MAX,
};
use oa_display::core::safety::{
    build_safety_with, safety_caps, FeedStatus, SafetyScene, SafetyStats, LAYER_BANNER,
    LAYER_BANNER_BG,
};
use oa_display::core::scene::{
    build_scene_with, scene_caps, scene_index, scratch_for, view_new_with_top_inset, SceneIndex,
    SceneStats, Scratch, View, LEGEND_STRIP_PX,
};
use oa_display::core::status_area::{
    build_status_area_at_with, build_status_area_with, status_area_caps, StatusAreaInputs,
    SurveillanceState,
};
use oa_display::core::text::{text_clipped, text_new, text_push_dec, text_push_str, text_str};
use oa_display::core::traffic::{
    block_spans_new, build_traffic, build_traffic_marked, caps_add, targets_clear,
    targets_malformed, targets_new, targets_refused, traffic_caps, BlockMarks, BlockSpans,
    TargetSet, TrafficBlockPolicy, TrafficStats, TrafficStyle, LAYER_BLOCK,
    MAX_TARGET_SYMBOL_RADIUS_PX,
};
use oa_net_state::inhibit::InhibitTable;
use oa_net_state::net::StateTable;
use std::fmt;

/// The frame's own text: current valid position candidates and actually drawn targets, bottom right.
const STAMP_SIZE: u8 = 12;
const STAMP_RIGHT_PX: i32 = 8;
/// Pixels from the bottom of the frame to the top of the stamp line, the footer.
pub const STAMP_FROM_BOTTOM_PX: i32 = 22;
const STAMP_BYTES: usize = 96;
/// The longest word a display sets beside one target (`NO SOURCE`).
const TARGET_WORD_BYTES: usize = 9;
const RAW_BANNER: &str = "RAW SURVEILLANCE ONLY";
const RAW_NO_POSITION_NOTICE: &str = "NO FRESH RAW POSITIONS";
const RAW_BANNER_SIZE: u8 = 16;
const RAW_BANNER_NARROW_SIZE: u8 = STAMP_SIZE;
const RAW_NOTICE_SIZE: u8 = STAMP_SIZE;
const RAW_BANNER_TOP_PX: i32 = 10;
const RAW_NOTICE_GAP_PX: i32 = 1;
const RAW_BANNER_PADDING_PX: i32 = 4;

/// Why a frame could not be made.
// A7.2: cold struct, size guard waived (errors are rare).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    Display(DisplayError),
    Render(RenderError),
    /// The conversion configuration is outside its ranges.
    Config(RowsError),
    /// The raw fallback input was not a bounded, ordered set of columns.
    RawInput(RawInputError),
    /// The mandatory raw-only banner cannot fit the viewport clear of map target symbols.
    RawBannerDoesNotFit {
        width: u32,
        height: u32,
    },
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::Display(e) => write!(f, "display list: {e}"),
            ReplayError::Render(e) => write!(f, "render: {e}"),
            ReplayError::Config(e) => write!(f, "configuration: {e}"),
            ReplayError::RawInput(e) => write!(f, "raw surveillance input: {e}"),
            ReplayError::RawBannerDoesNotFit { width, height } => write!(
                f,
                "raw surveillance banner cannot fit safely in {width}x{height} viewport"
            ),
        }
    }
}

impl std::error::Error for ReplayError {}

impl From<DisplayError> for ReplayError {
    fn from(e: DisplayError) -> Self {
        ReplayError::Display(e)
    }
}

impl From<RenderError> for ReplayError {
    fn from(e: RenderError) -> Self {
        ReplayError::Render(e)
    }
}

impl From<RawInputError> for ReplayError {
    fn from(e: RawInputError) -> Self {
        ReplayError::RawInput(e)
    }
}

/// What to draw. Plain data; A7.2: cold struct (one per run).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReplayConfig {
    pub centre_lat_e7: i32,
    pub centre_lon_e7: i32,
    pub range_nm: f64,
    pub width: u32,
    pub height: u32,
    /// Targets one frame can hold; more are refused, counted and said on the frame.
    pub max_targets: usize,
    pub style: TrafficStyle,
    pub convert: ConvertConfig,
}

/// The state of a replay: the model, the view, every table. A7.2: cold struct (one per run).
pub struct Replay {
    pub cfg: ReplayConfig,
    pub spec: FrameSpec,
    /// The pixels of the last [`replay_raster`].
    pub buf: Vec<u8>,
    pub list: DisplayList,
    pub set: TargetSet,
    /// Where the last build put each target's data block.
    pub spans: BlockSpans,
    /// The tracks coasting at the last [`replay_prepare`], for the coast list.
    pub coast: Vec<CoastEntry>,
    /// Coasting tracks that did not fit `coast`, counted on the list.
    pub coast_omitted: u32,
    /// Whether the replay draws the coast list and the status area. An application that reserves
    /// extra top rows ([`replay_new_with_top_inset`]) owns that furniture and gets neither.
    pub furniture: bool,
    /// The text rows `[first, end)` the last frame's coast list and status area occupy; `(0, 0)`
    /// when none were drawn. A caller that places data blocks keeps them clear of these rows.
    pub furniture_rows: (usize, usize),
    /// The layer the furniture is drawn on: the data block layer, or a lower one so that a block's
    /// alert tag drawn over it stays on top.
    pub furniture_layer: u8,
    /// The top, in pixels from the top of the frame, of the coast list and of the status area. An
    /// application that stands other lists at the top of the scope puts them below those. `None`
    /// draws both at the top of the scope, below the reserved top rows.
    pub furniture_tops_px: Option<(i32, i32)>,
    /// The text sizes every row of a frame is drawn at; today's unless a viewing profile sets
    /// them. Set before the first frame.
    pub sizes: TextSizes,
    pub view: View,
    /// Whether the list has room for a word beside each target ([`replay_target_words`]).
    target_words: bool,
    model: Model,
    index: SceneIndex,
    scratch: Scratch,
    ell: oa_geo::Ellipsoid,
    /// The row order of the list, for the one visit per primitive of [`replay_raster`].
    raster: RasterScratch,
    /// The static map layers as last drawn, and what they were drawn from.
    static_cache: StaticCache,
    /// The list as last drawn by [`replay_raster_incremental`], for drawing only what changed.
    inc: Incremental,
    /// SHA-256 of the model's snapshot, the model part of the background's key. The model is
    /// private and never changes after [`replay_new`], so this is fixed for the replay.
    model_hash: [u8; 32],
}

/// Owned checkpoint for an offline transaction; fixed buffer reservations are retained.
pub fn replay_checkpoint(source: &Replay) -> Option<Replay> {
    Some(Replay {
        cfg: source.cfg,
        spec: source.spec,
        buf: {
            let mut buf = Vec::new();
            buf.try_reserve_exact(source.buf.len()).ok()?;
            buf.extend_from_slice(&source.buf);
            buf
        },
        list: oa_display::core::list::list_checkpoint(&source.list)?,
        set: oa_display::core::traffic::targets_checkpoint(&source.set)?,
        spans: block_spans_new(source.cfg.max_targets),
        coast: Vec::with_capacity(source.cfg.max_targets),
        coast_omitted: source.coast_omitted,
        furniture: source.furniture,
        furniture_rows: source.furniture_rows,
        furniture_layer: source.furniture_layer,
        furniture_tops_px: source.furniture_tops_px,
        sizes: source.sizes,
        view: source.view,
        target_words: source.target_words,
        model: source.model.clone(),
        index: source.index.clone(),
        scratch: source.scratch.clone(),
        ell: source.ell.clone(),
        raster: raster_scratch_new(&source.list.caps).ok()?,
        // Cold: the first frame after a checkpoint draws the background again.
        static_cache: static_cache_new(&source.spec).ok()?,
        inc: incremental_new(&source.list.caps, &source.spec).ok()?,
        model_hash: source.model_hash,
    })
}

/// The airspace model the replay holds, read only: the scale tool's memory report walks it.
pub fn replay_model(r: &Replay) -> &Model {
    &r.model
}

/// The buffers the replay keeps privately, read only, for the scale tool's memory report: the
/// scene index, the label scratch, the raster row order and the cached background.
pub struct ReplayBuffers<'a> {
    pub index: &'a SceneIndex,
    pub scratch: &'a Scratch,
    pub raster_order: &'a Vec<u32>,
    pub static_background: &'a Vec<u8>,
}

/// The replay's private buffers.
pub fn replay_buffers(r: &Replay) -> ReplayBuffers<'_> {
    ReplayBuffers {
        index: &r.index,
        scratch: &r.scratch,
        raster_order: oa_display::core::raster_cache::raster_scratch_order(&r.raster),
        static_background: oa_display::core::raster_cache::static_cache_background(&r.static_cache),
    }
}

/// Health telemetry supplied by the scope producer as of the frame time. The historical replay
/// command uses [`replay_build`] because its clip provides traffic observations only.
#[derive(Clone, Copy, Debug)]
pub struct ReplaySafety<'a> {
    pub states: &'a StateTable,
    pub inhibits: &'a InhibitTable,
    pub feeds: &'a [FeedStatus],
    /// Time of the newest accepted track update, not merely the newest emitted row.
    pub newest_track_ns: Option<i64>,
    pub frozen_limit_ns: i64,
    /// Use the compact safety status header only when the caller owns that reserved band.
    /// Defaults false at every existing caller; regional presentation is the sole opt-in.
    pub use_reserved_status_header: bool,
    /// Optional regional per-target detail policy derived from the same frame's flight views.
    pub traffic_block_policies: Option<&'a [TrafficBlockPolicy]>,
    /// The conflict probe's state for the banner; none (the default) draws no probe line.
    pub probe: oa_display::core::safety::ProbeBanner,
    /// Addresses of both aircraft of every pair whose conflict alert a controller suppressed; each
    /// target carries the `CI` tag. Empty draws nothing new.
    pub ca_inhibited: &'a [u32],
    /// Addresses of the aircraft whose 95 % radius conflict alert held to its cap this cycle; each
    /// target carries the `RCAP` tag. Empty draws nothing new.
    pub ca_r95_clamped: &'a [u32],
}

/// What one frame build drew and left out. A7.2: cold struct (one per frame).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameInfo {
    pub scene: SceneStats,
    pub traffic: TrafficStats,
    pub convert: ConvertStats,
    /// Targets the set refused at capacity.
    pub refused: u32,
    /// Targets the set refused as not valid.
    pub malformed: u32,
    /// Frame status text did not fit its buffer (stamp, or the raw-only banner).
    pub stamp_clipped: bool,
    /// A supplied ownership line was valid but did not fit this projection, so it was omitted.
    pub ownership_clipped: bool,
    /// Exact safety-layer presentation accounting when the caller supplied safety telemetry.
    /// `None` means no safety layer was composed; it is not a zero-valued healthy result.
    pub safety_stats: Option<SafetyStats>,
    /// What the coast list drew.
    pub coast: CoastListStats,
}

/// Allocates every table for the model and the configuration.
pub fn replay_new(model: Model, cfg: &ReplayConfig) -> Result<Replay, ReplayError> {
    replay_new_with_top_inset(model, cfg, LEGEND_STRIP_PX)
}

/// Allocates a replay while reserving additional top rows for application-owned furniture.
/// `top_inset` must be at least [`LEGEND_STRIP_PX`] and leaves the projection to enforce its
/// minimum map height, dimensions and pixel cap before any replay tables are allocated.
pub fn replay_new_with_top_inset(
    model: Model,
    cfg: &ReplayConfig,
    top_inset: u32,
) -> Result<Replay, ReplayError> {
    convert_check(&cfg.convert).map_err(ReplayError::Config)?;
    // The conversion makes `convert.trail_n` history positions and the drawing shows
    // `style.trail_n`; two numbers for one setting would silently draw the smaller.
    if cfg.convert.trail_n != cfg.style.trail_n {
        return Err(ReplayError::Config(RowsError::Config(
            "the conversion and the style disagree on the trail length",
        )));
    }
    let view = view_new_with_top_inset(
        cfg.centre_lat_e7,
        cfg.centre_lon_e7,
        cfg.range_nm,
        cfg.width,
        cfg.height,
        top_inset,
    )?;
    let spec = FrameSpec {
        width: cfg.width,
        height: cfg.height,
        stride: cfg.width.saturating_mul(4),
    };
    let stamp = ListCaps {
        lines: 0,
        rects: 1,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: 3,
        text_bytes: STAMP_BYTES + RAW_BANNER.len() + RAW_NO_POSITION_NOTICE.len(),
    };
    // The traffic rows are sized for the longest trail the display holds (`MAX_TRAIL`), which
    // covers any trail length a controller can ask for (`ctl_tools`), whatever the start-up one.
    let caps = caps_add(
        &caps_add(
            &scene_caps(&model)?,
            &caps_add(
                &caps_add(&traffic_caps(cfg.max_targets, &cfg.style)?, &ctl_caps())?,
                &caps_add(&safety_caps(), &ownership_caps())?,
            )?,
        )?,
        &caps_add(&stamp, &caps_add(&coast_caps(), &status_area_caps())?)?,
    )?;
    let index = scene_index(&model);
    let scratch = scratch_for(&model, &view)?;
    // An unencodable model keys the background as all zeros; the model cannot change, so the key
    // still names it.
    let model_hash = oa_airspace::core::snapshot::encode(&model)
        .map(|bytes| oa_sha256::core::sha256::sha256(&bytes))
        .unwrap_or([0; 32]);
    let list = list_new(caps)?;
    let inc = incremental_new(&list.caps, &spec)?;
    Ok(Replay {
        cfg: *cfg,
        buf: vec![0u8; frame_len(&spec)],
        raster: raster_scratch_new(&list.caps)?,
        static_cache: static_cache_new(&spec)?,
        inc,
        model_hash,
        spec,
        list,
        set: targets_new(cfg.max_targets)?,
        spans: block_spans_new(cfg.max_targets),
        coast: Vec::with_capacity(cfg.max_targets),
        coast_omitted: 0,
        furniture: top_inset == LEGEND_STRIP_PX,
        furniture_rows: (0, 0),
        furniture_layer: oa_display::core::traffic::LAYER_BLOCK,
        furniture_tops_px: None,
        sizes: TEXT_SIZES_TODAY,
        view,
        target_words: false,
        model,
        index,
        scratch,
        ell: oa_geo::wgs84(),
    })
}

/// Makes room in the list, once, for one word beside each target the replay can hold: only a display
/// that sets such words asks for it. The tables of the raster stay as they are, so a list with more
/// rows than they have room for is drawn whole, with the same pixels.
pub fn replay_target_words(r: &mut Replay) -> Result<(), ReplayError> {
    if !r.target_words {
        let words = r.cfg.max_targets;
        list_more_texts(&mut r.list, words, words.saturating_mul(TARGET_WORD_BYTES))?;
        r.target_words = true;
    }
    Ok(())
}

/// Builds the display list of the frame at `t_ns`: the map, then the traffic, then `stamp` and the
/// target count. On an error the list is faulted and [`replay_raster`] refuses it.
pub fn replay_build(
    r: &mut Replay,
    store: &RowStore,
    calls: &Callsigns,
    t_ns: i64,
    stamp: &str,
) -> Result<FrameInfo, ReplayError> {
    replay_build_with_overlays(r, store, calls, t_ns, stamp, None, None)
}

/// Builds a frame directly from caller-owned raw observation columns, without using tracker
/// output. The caller must supply only observations available by as-of time: the columns encode
/// observation time, not receipt time. Only observations at or before as-of and no older than the
/// finite cutoff in the raw reducer can appear. No ownership, callsign, coast, trail, or
/// extrapolated position is inferred. The banner makes this step down visible to the controller;
/// if no unique fresh valid raw position exists, it also says so, even when the map is empty.
/// On any error, the previous list is cleared and rasterization is refused.
pub fn replay_build_raw(
    r: &mut Replay,
    observations: &RawObservationColumns<'_>,
    as_of_ns: i64,
    stamp: &str,
) -> Result<(FrameInfo, RawStats), ReplayError> {
    replay_build_raw_with_after_gap(r, observations, None, as_of_ns, stamp)
}

/// The text rows [`replay_raw_failure_banner`] draws.
pub const RAW_FAILURE_BANNER_ROWS: usize = 2;
/// Pixels between the map area's top edge and the first line of the failure banner.
const RAW_FAILURE_GAP_PX: i32 = 4;

/// Fills the target set with the bare positions of `observations` as of `as_of_ns`, for a live
/// session whose tracking has failed: the same freshness, validity and map rules as
/// [`replay_build_raw`] (it uses the same reducer), but the targets carry no flag, so no tag or
/// data block text is drawn for them. Draw them with [`replay_build_prepared`] and then
/// [`replay_raw_failure_banner`].
pub fn replay_prepare_raw(
    r: &mut Replay,
    observations: &RawObservationColumns<'_>,
    as_of_ns: i64,
) -> Result<RawStats, ReplayError> {
    targets_clear(&mut r.set);
    let stats =
        raw_targets_at_with_after_gap(observations, None, as_of_ns, &r.view.proj, &mut r.set)?;
    oa_display::core::traffic::targets_unmark(&mut r.set, oa_display::core::traffic::T_UNCERTAIN);
    Ok(stats)
}

/// Draws the two lines of the tracking-failure notice at the top of the map area, in the alert
/// colour with no background (a position under the text stays visible): `banner`, and under it
/// `age_line`. Refused, with the list left as it was, when a line does not fit the width.
pub fn replay_raw_failure_banner(
    r: &mut Replay,
    banner: &str,
    age_line: &str,
) -> Result<(), ReplayError> {
    let (width, height) = (r.spec.width, r.spec.height);
    let fits = |label: &str, size: u8| {
        let w = i64::from(text_width_units(label.chars().count()))
            .saturating_mul(i64::from(size))
            .saturating_add(i64::from(CAP_HEIGHT) - 1)
            / i64::from(CAP_HEIGHT);
        w <= i64::from(width)
    };
    let size = if fits(banner, RAW_BANNER_SIZE) {
        RAW_BANNER_SIZE
    } else {
        RAW_BANNER_NARROW_SIZE
    };
    if !fits(banner, size) || !fits(age_line, RAW_NOTICE_SIZE) {
        return Err(ReplayError::RawBannerDoesNotFit { width, height });
    }
    let x = i32::try_from(width / 2)
        .unwrap_or(i32::MAX)
        .saturating_mul(16);
    let top = i32::try_from(r.view.proj.top_inset)
        .unwrap_or(i32::MAX)
        .saturating_add(RAW_FAILURE_GAP_PX);
    for (text, y, size) in [
        (banner, top, size),
        (
            age_line,
            top + i32::from(size) + RAW_NOTICE_GAP_PX,
            RAW_NOTICE_SIZE,
        ),
    ] {
        push_text(
            &mut r.list,
            (x, y.saturating_mul(16)),
            size,
            ALIGN_CENTRE,
            palette::ALERT,
            LAYER_BANNER,
            text,
        )?;
    }
    Ok(())
}

/// Raw replay for a shell that has after-gap metadata alongside the stable public columns.
pub fn replay_build_raw_with_after_gap(
    r: &mut Replay,
    observations: &RawObservationColumns<'_>,
    after_gap: Option<&[bool]>,
    as_of_ns: i64,
    stamp: &str,
) -> Result<(FrameInfo, RawStats), ReplayError> {
    list_clear(&mut r.list);
    targets_clear(&mut r.set);
    let result = (|| {
        let (width, height) = (r.spec.width, r.spec.height);
        let text_half_span = |label: &str, size: u8| {
            let banner_width = i64::from(text_width_units(label.chars().count()))
                .saturating_mul(i64::from(size))
                .saturating_add(i64::from(CAP_HEIGHT) - 1)
                / i64::from(CAP_HEIGHT);
            banner_width.saturating_add(1) / 2 + i64::from(RAW_BANNER_PADDING_PX)
        };
        let top_inset = i64::from(r.view.proj.top_inset);
        let box_fits = |half_span: i64, bottom: i32| {
            half_span * 2 <= i64::from(width)
                && i64::from(bottom) <= i64::from(height)
                && i64::from(bottom) + i64::from(MAX_TARGET_SYMBOL_RADIUS_PX) < top_inset
        };
        let full_span = text_half_span(RAW_BANNER, RAW_BANNER_SIZE);
        let (banner_size, half_span) = if full_span * 2 <= i64::from(width) {
            (RAW_BANNER_SIZE, full_span)
        } else {
            (
                RAW_BANNER_NARROW_SIZE,
                text_half_span(RAW_BANNER, RAW_BANNER_NARROW_SIZE),
            )
        };
        let one_line_bottom = RAW_BANNER_TOP_PX + i32::from(banner_size) + RAW_BANNER_PADDING_PX;
        if !box_fits(half_span, one_line_bottom) {
            return Err(ReplayError::RawBannerDoesNotFit { width, height });
        }
        let raw = raw_targets_at_with_after_gap(
            observations,
            after_gap,
            as_of_ns,
            &r.view.proj,
            &mut r.set,
        )?;
        let no_fresh_positions = raw.fresh_valid_positions == 0;
        let (banner_bottom, banner_half_span) = if no_fresh_positions {
            let half_span = half_span.max(text_half_span(RAW_NO_POSITION_NOTICE, RAW_NOTICE_SIZE));
            let notice_bottom = one_line_bottom + RAW_NOTICE_GAP_PX + i32::from(RAW_NOTICE_SIZE);
            if !box_fits(half_span, notice_bottom) {
                return Err(ReplayError::RawBannerDoesNotFit { width, height });
            }
            (notice_bottom, half_span)
        } else {
            (one_line_bottom, half_span)
        };
        let scene = build_scene_with(
            &mut r.list,
            &r.model,
            &r.index,
            &r.view,
            &mut r.scratch,
            &r.sizes,
        )?;
        let traffic = build_traffic(&mut r.list, &r.view.proj, &r.ell, &r.set, &r.cfg.style)?;

        let current_positions = raw.fresh_valid_positions;
        let mut status = text_new();
        text_push_str(&mut status, stamp);
        text_push_str(&mut status, "  CURRENT POSITIONS ");
        text_push_dec(&mut status, current_positions, 0);
        text_push_str(&mut status, " / DRAWN ");
        text_push_dec(&mut status, u64::from(traffic.drawn), 0);
        let y = i32::try_from(r.cfg.height)
            .unwrap_or(i32::MAX)
            .saturating_sub(STAMP_FROM_BOTTOM_PX)
            .saturating_mul(16);
        let x = i32::try_from(r.cfg.width)
            .unwrap_or(i32::MAX)
            .saturating_sub(STAMP_RIGHT_PX)
            .saturating_mul(16);
        push_text(
            &mut r.list,
            (x, y),
            STAMP_SIZE,
            ALIGN_RIGHT,
            palette::TEXT,
            LAYER_BLOCK,
            text_str(&status),
        )?;

        let banner_x = i32::try_from(width / 2).unwrap_or(i32::MAX);
        let banner_half_span = i32::try_from(banner_half_span).unwrap_or(i32::MAX);
        // The legend is opaque and sits above traffic. Use the safety overlay layers for the
        // raw banner so a successfully drawn scope always identifies its source.
        push_rect(
            &mut r.list,
            (
                banner_x.saturating_sub(banner_half_span).saturating_mul(16),
                (RAW_BANNER_TOP_PX - RAW_BANNER_PADDING_PX) * 16,
            ),
            (
                banner_x.saturating_add(banner_half_span).saturating_mul(16),
                banner_bottom * 16,
            ),
            palette::BACKGROUND,
            LAYER_BANNER_BG,
        )?;
        let mut banner = text_new();
        text_push_str(&mut banner, RAW_BANNER);
        push_text(
            &mut r.list,
            (banner_x.saturating_mul(16), RAW_BANNER_TOP_PX * 16),
            banner_size,
            ALIGN_CENTRE,
            palette::ALERT,
            LAYER_BANNER,
            text_str(&banner),
        )?;
        if no_fresh_positions {
            let notice_y = RAW_BANNER_TOP_PX + i32::from(banner_size) + RAW_NOTICE_GAP_PX;
            let mut notice = text_new();
            text_push_str(&mut notice, RAW_NO_POSITION_NOTICE);
            if text_clipped(&notice) {
                return Err(ReplayError::RawBannerDoesNotFit { width, height });
            }
            push_text(
                &mut r.list,
                (banner_x.saturating_mul(16), notice_y * 16),
                RAW_NOTICE_SIZE,
                ALIGN_CENTRE,
                palette::ALERT,
                LAYER_BANNER,
                text_str(&notice),
            )?;
        }
        Ok((
            FrameInfo {
                scene,
                traffic,
                convert: ConvertStats::default(),
                refused: targets_refused(&r.set),
                malformed: targets_malformed(&r.set),
                stamp_clipped: text_clipped(&status) || text_clipped(&banner),
                ownership_clipped: false,
                safety_stats: None,
                coast: CoastListStats::default(),
            },
            raw,
        ))
    })();
    if result.is_err() {
        list_clear(&mut r.list);
        r.list.faulted = true;
        targets_clear(&mut r.set);
    }
    result
}

/// What the status area shows for a frame at `t_ns`. The replay knows no altimeter setting and no
/// altitude filter, so those are unknown and open. The surveillance state is that of the safety
/// layer when one was composed (a frozen picture failed, anything on the banner degraded) and
/// unknown otherwise: a replay with no health data never claims the picture is normal.
pub fn status_inputs(
    range_nm: f64,
    t_ns: i64,
    safety: Option<&SafetyStats>,
    traffic: &TrafficStats,
) -> StatusAreaInputs {
    let day_s = i64::rem_euclid(t_ns / NS_PER_S, 86_400);
    StatusAreaInputs {
        utc_seconds_of_day: u32::try_from(day_s).ok(),
        range_nm: oa_math::clamp_f64(oa_ieee::round(range_nm), 0.0, f64::from(u32::MAX)) as u32,
        altimeter_hundredths: None,
        filter_low_hundreds: None,
        filter_high_hundreds: None,
        surveillance: match safety {
            None => SurveillanceState::Unknown,
            Some(s) if s.frozen => SurveillanceState::Failed,
            Some(s) if s.banner_lines > 0 => SurveillanceState::Degraded,
            Some(_) => SurveillanceState::Normal,
        },
        unowned_tracks: traffic.ownership_unknown_tracks,
    }
}

/// Builds a scope frame with optional safety telemetry and caller-supplied ownership evidence.
/// Ownership is presentation input only; this function does not infer it from NAM acknowledgments.
/// A valid line that cannot fit is omitted and reported by `FrameInfo`. If safety rendering returns
/// an error after drawing a fallback banner, the caller can still render that banner;
/// [`replay_raster`] continues to reject a faulted list.
pub fn replay_build_with_overlays(
    r: &mut Replay,
    store: &RowStore,
    calls: &Callsigns,
    t_ns: i64,
    stamp: &str,
    safety: Option<&ReplaySafety<'_>>,
    ownership: Option<&OwnershipStatus>,
) -> Result<FrameInfo, ReplayError> {
    let convert = replay_prepare(r, store, calls, t_ns);
    replay_build_prepared(r, &convert, t_ns, stamp, safety, ownership, None)
}

/// The first half of a frame: the targets at `t_ns` are put in `r.set`. A caller that needs them
/// before the frame is drawn (the conflict alert, whose result is drawn on the blocks) runs this,
/// then [`replay_build_prepared`] with `convert` as it was returned.
pub fn replay_prepare(
    r: &mut Replay,
    store: &RowStore,
    calls: &Callsigns,
    t_ns: i64,
) -> ConvertStats {
    targets_clear(&mut r.set);
    r.coast_omitted = if r.furniture {
        coast_entries_at(
            store,
            calls,
            t_ns,
            &r.cfg.convert,
            r.cfg.max_targets,
            &mut r.coast,
        )
    } else {
        r.coast.clear();
        0
    };
    targets_at(store, calls, t_ns, &r.cfg.convert, &r.view.proj, &mut r.set)
}

/// Sets the text sizes, the data block style and the top inset the frame is drawn with, before
/// the first frame: the view is made again at `top_inset` (the strip the sizes need) and keeps
/// its layers, ranges and diagnostics. Nothing is allocated beyond the projection. Refused, and
/// nothing changed, when the view cannot be made.
pub fn replay_set_position(
    r: &mut Replay,
    sizes: TextSizes,
    style: TrafficStyle,
    top_inset: u32,
) -> Result<(), ReplayError> {
    let mut view = view_new_with_top_inset(
        r.cfg.centre_lat_e7,
        r.cfg.centre_lon_e7,
        r.cfg.range_nm,
        r.cfg.width,
        r.cfg.height,
        top_inset,
    )?;
    view.layers = r.view.layers;
    view.fix_max_nm = r.view.fix_max_nm;
    view.terminal_wpt_max_nm = r.view.terminal_wpt_max_nm;
    view.runway_max_nm = r.view.runway_max_nm;
    view.non_ifr_airport_max_nm = r.view.non_ifr_airport_max_nm;
    view.minor_navaid_max_nm = r.view.minor_navaid_max_nm;
    view.label_max_nm = r.view.label_max_nm;
    view.major_label_max_nm = r.view.major_label_max_nm;
    view.diagnostics = r.view.diagnostics;
    r.view = view;
    r.sizes = sizes;
    r.cfg.style = style;
    Ok(())
}

/// Makes the view again about a new centre and range, between two frames: the layers, ranges and
/// diagnostics, the screen and the top inset are kept. Every layer is built from the view each
/// frame and the cached background is keyed on it, so the next frame is drawn whole at the new
/// view. Refused, with nothing changed, when the projection cannot be made.
pub fn replay_set_view(
    r: &mut Replay,
    centre_lat_e7: i32,
    centre_lon_e7: i32,
    range_nm: f64,
) -> Result<(), ReplayError> {
    let mut view = view_new_with_top_inset(
        centre_lat_e7,
        centre_lon_e7,
        range_nm,
        r.cfg.width,
        r.cfg.height,
        r.view.proj.top_inset,
    )?;
    view.layers = r.view.layers;
    view.fix_max_nm = r.view.fix_max_nm;
    view.terminal_wpt_max_nm = r.view.terminal_wpt_max_nm;
    view.runway_max_nm = r.view.runway_max_nm;
    view.non_ifr_airport_max_nm = r.view.non_ifr_airport_max_nm;
    view.minor_navaid_max_nm = r.view.minor_navaid_max_nm;
    view.label_max_nm = r.view.label_max_nm;
    view.major_label_max_nm = r.view.major_label_max_nm;
    view.diagnostics = r.view.diagnostics;
    r.view = view;
    r.cfg.centre_lat_e7 = centre_lat_e7;
    r.cfg.centre_lon_e7 = centre_lon_e7;
    r.cfg.range_nm = range_nm;
    Ok(())
}

/// Why a fix name gives no centre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixError {
    /// The adaptation has no point with that identifier.
    Unknown,
    /// More than one point of that name, at this many distinct positions.
    Ambiguous(usize),
}

/// The position of the point the adaptation names `ident`: a fix, navaid or airport, not a runway
/// end or localizer (those carry an airport). Several rows of one name at one place (a VOR and its
/// DME) are that place; rows of one name at different places are ambiguous and give none.
pub fn replay_fix_position(r: &Replay, ident: &str) -> Result<(i32, i32), FixError> {
    use oa_airspace::core::model::{at, point_key, PointIx};
    let m = &r.model;
    let name_at = |row: usize| -> Option<&str> {
        point_key(m, PointIx::new(u32::try_from(row).ok()?)).map(|key| key.ident)
    };
    let (mut lo, mut hi) = (0usize, m.points.kind.len());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if name_at(mid).is_some_and(|name| name < ident) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let mut places: Vec<(i32, i32)> = Vec::new();
    let mut row = lo;
    while name_at(row) == Some(ident) {
        let key = u32::try_from(row)
            .ok()
            .and_then(|ix| point_key(m, PointIx::new(ix)));
        if key.is_some_and(|key| key.scope.is_empty()) {
            let lat = at(&m.points.lat, u32::try_from(row).unwrap_or(u32::MAX));
            let lon = at(&m.points.lon, u32::try_from(row).unwrap_or(u32::MAX));
            if let Some(place) = lat.zip(lon) {
                if !places.contains(&place) {
                    places.push(place);
                }
            }
        }
        row += 1;
    }
    match places.as_slice() {
        [] => Err(FixError::Unknown),
        [place] => Ok(*place),
        many => Err(FixError::Ambiguous(many.len())),
    }
}

/// The centre `north_cnm` and `east_cnm` hundredths of a nautical mile from the view's centre,
/// measured on the ellipsoid, as latitude and longitude in 1e-7 degrees. `None` when the offset
/// leaves the map.
pub fn replay_offset_centre(r: &Replay, north_cnm: i32, east_cnm: i32) -> Option<(i32, i32)> {
    let proj = &r.view.proj;
    let frame = oa_geo::aeqd::frame_new(
        f64::from(proj.centre_lat_e7) * 1e-7,
        f64::from(proj.centre_lon_e7) * 1e-7,
    );
    let metres = |cnm: i32| f64::from(cnm) * 0.01 * oa_display::core::project::NM_M;
    let (lat, lon) = oa_geo::aeqd::unproject(&frame, metres(east_cnm), metres(north_cnm))?;
    let e7 = |degrees: f64, limit: i32| -> Option<i32> {
        let value = oa_ieee::round(degrees * 1e7);
        (value.abs() <= f64::from(limit)).then_some(value as i32)
    };
    Some((e7(lat, 900_000_000)?, e7(lon, 1_800_000_000)?))
}

/// Draws the coast list and the status area when the replay has them, on the furniture layer, and
/// notes the text rows they took. Without furniture nothing is drawn and no rows are noted.
fn draw_furniture(
    r: &mut Replay,
    t_ns: i64,
    safety_stats: Option<&SafetyStats>,
    traffic: &TrafficStats,
) -> Result<CoastListStats, ReplayError> {
    r.furniture_rows = (0, 0);
    if !r.furniture {
        return Ok(CoastListStats::default());
    }
    let first_row = r.list.texts.x.len();
    let inputs = status_inputs(r.cfg.range_nm, t_ns, safety_stats, traffic);
    let coast = if let Some((coast_top, status_top)) = r.furniture_tops_px {
        let coast =
            build_coast_list_at_with(&mut r.list, &r.coast, r.coast_omitted, coast_top, &r.sizes)?;
        build_status_area_at_with(&mut r.list, &r.view.proj, &inputs, status_top, &r.sizes)?;
        coast
    } else {
        let coast = build_coast_list_with(
            &mut r.list,
            &r.view.proj,
            &r.coast,
            r.coast_omitted,
            &r.sizes,
        )?;
        build_status_area_with(&mut r.list, &r.view.proj, &inputs, &r.sizes)?;
        coast
    };
    let end_row = r.list.texts.x.len();
    r.furniture_rows = (first_row, end_row);
    if let Some(layers) = r.list.texts.layer.get_mut(first_row..end_row) {
        layers.fill(r.furniture_layer);
        // The raster draws only the layers a list says it uses.
        let bit = 1u16.checked_shl(u32::from(r.furniture_layer)).unwrap_or(0);
        r.list.layers_used |= bit;
    }
    Ok(coast)
}

/// The second half of a frame, over the targets [`replay_prepare`] put in the set: the same frame
/// as [`replay_build_with_overlays`], with the alert tags of `marks` on the data blocks.
pub fn replay_build_prepared(
    r: &mut Replay,
    convert: &ConvertStats,
    t_ns: i64,
    stamp: &str,
    safety: Option<&ReplaySafety<'_>>,
    ownership: Option<&OwnershipStatus>,
    marks: Option<&BlockMarks<'_>>,
) -> Result<FrameInfo, ReplayError> {
    let convert = *convert;
    if let Some(inhibited) = safety.map(|s| s.ca_inhibited).filter(|a| !a.is_empty()) {
        oa_display::core::traffic::targets_mark(
            &mut r.set,
            inhibited,
            oa_display::core::traffic::T_CA_INHIBITED,
        );
    }
    if let Some(clamped) = safety.map(|s| s.ca_r95_clamped).filter(|a| !a.is_empty()) {
        oa_display::core::traffic::targets_mark(
            &mut r.set,
            clamped,
            oa_display::core::traffic::T_R95_CLAMPED,
        );
    }
    let scene = build_scene_with(
        &mut r.list,
        &r.model,
        &r.index,
        &r.view,
        &mut r.scratch,
        &r.sizes,
    )?;
    let policy = safety.and_then(|s| s.traffic_block_policies);
    let traffic = if let Some(marks) = marks {
        let marks = BlockMarks {
            policy,
            notice_px: Some(r.sizes.traffic_notice),
            ..*marks
        };
        build_traffic_marked(
            &mut r.list,
            &r.view.proj,
            &r.ell,
            &r.set,
            &r.cfg.style,
            &mut r.spans,
            &marks,
        )?
    } else {
        let marks = BlockMarks {
            policy,
            notice_px: Some(r.sizes.traffic_notice),
            ..BlockMarks::default()
        };
        build_traffic_marked(
            &mut r.list,
            &r.view.proj,
            &r.ell,
            &r.set,
            &r.cfg.style,
            &mut r.spans,
            &marks,
        )?
    };
    let safety_stats = if let Some(s) = safety {
        let scene = SafetyScene {
            states: s.states,
            inhibits: s.inhibits,
            now_ns: t_ns,
            feeds: s.feeds,
            newest_track_ns: s.newest_track_ns,
            frozen_limit_ns: s.frozen_limit_ns,
            targets: &r.set,
            probe: s.probe,
        };
        if s.use_reserved_status_header {
            Some(
                oa_display::core::safety::build_safety_in_reserved_header_with(
                    &mut r.list,
                    &r.view.proj,
                    &scene,
                    &r.sizes,
                )?,
            )
        } else {
            Some(build_safety_with(
                &mut r.list,
                &r.view.proj,
                &scene,
                &r.sizes,
            )?)
        }
    } else {
        None
    };
    let coast = draw_furniture(r, t_ns, safety_stats.as_ref(), &traffic)?;
    let ownership_clipped = if let Some(status) = ownership {
        if ownership_status_fits_with(&r.view.proj, status, &r.sizes)? {
            build_ownership_status_with(&mut r.list, &r.view.proj, status, &r.sizes)?;
            false
        } else {
            true
        }
    } else {
        false
    };
    let current_positions = u64::from(convert.added)
        + u64::from(convert.off_map)
        + u64::from(convert.unprojectable)
        + u64::from(targets_refused(&r.set))
        + u64::from(targets_malformed(&r.set));
    let mut tb = text_new();
    text_push_str(&mut tb, stamp);
    text_push_str(&mut tb, "  CURRENT POSITIONS ");
    text_push_dec(&mut tb, current_positions, 0);
    text_push_str(&mut tb, " / DRAWN ");
    text_push_dec(&mut tb, u64::from(traffic.drawn), 0);
    let y = i32::try_from(r.cfg.height)
        .unwrap_or(i32::MAX)
        .saturating_sub(STAMP_FROM_BOTTOM_PX)
        .saturating_mul(16);
    let x = i32::try_from(r.cfg.width)
        .unwrap_or(i32::MAX)
        .saturating_sub(STAMP_RIGHT_PX)
        .saturating_mul(16);
    push_text(
        &mut r.list,
        (x, y),
        STAMP_SIZE,
        ALIGN_RIGHT,
        palette::TEXT,
        LAYER_BLOCK,
        text_str(&tb),
    )?;
    Ok(FrameInfo {
        scene,
        traffic,
        convert,
        refused: targets_refused(&r.set),
        malformed: targets_malformed(&r.set),
        stamp_clipped: text_clipped(&tb),
        ownership_clipped,
        safety_stats,
        coast,
    })
}

/// What a published picture is drawn from, beside the targets the replay holds: the engine's banner
/// lines, the `NOT PROVIDED` line, the inhibition areas in force, the data-block policies and the
/// ownership line.
#[derive(Clone, Copy, Debug)]
pub struct PictureInputs<'a> {
    pub lines: &'a [oa_display::core::safety::PictureLine<'a>],
    pub not_provided: Option<(&'a str, u32)>,
    pub inhibits: &'a [oa_display::core::safety::PictureInhibit<'a>],
    pub policy: Option<&'a [TrafficBlockPolicy]>,
    pub ownership: Option<&'a OwnershipStatus>,
}

/// The second half of a frame drawn from a published picture: [`replay_build_prepared`] with the
/// safety layer taken from what the engine published ([`PictureInputs`]) and not from its tables.
/// The targets in `r.set` carry every flag the engine set, so none is marked here. The safety layer
/// is always drawn, in the strip's reserved header.
pub fn replay_build_published(
    r: &mut Replay,
    convert: &ConvertStats,
    t_ns: i64,
    stamp: &str,
    banner: &PictureInputs<'_>,
    marks: Option<&BlockMarks<'_>>,
) -> Result<FrameInfo, ReplayError> {
    let convert = *convert;
    let scene = build_scene_with(
        &mut r.list,
        &r.model,
        &r.index,
        &r.view,
        &mut r.scratch,
        &r.sizes,
    )?;
    let marks = BlockMarks {
        policy: banner.policy,
        notice_px: Some(r.sizes.traffic_notice),
        ..marks.copied().unwrap_or_default()
    };
    let traffic = build_traffic_marked(
        &mut r.list,
        &r.view.proj,
        &r.ell,
        &r.set,
        &r.cfg.style,
        &mut r.spans,
        &marks,
    )?;
    let safety = oa_display::core::safety::PictureSafety {
        lines: banner.lines,
        not_provided: banner.not_provided,
        inhibits: banner.inhibits,
        targets: &r.set,
    };
    let safety_stats = Some(
        oa_display::core::safety::build_picture_safety_in_reserved_header_with(
            &mut r.list,
            &r.view.proj,
            &safety,
            &r.sizes,
        )?,
    );
    let coast = draw_furniture(r, t_ns, safety_stats.as_ref(), &traffic)?;
    let ownership_clipped = if let Some(status) = banner.ownership {
        if ownership_status_fits_with(&r.view.proj, status, &r.sizes)? {
            build_ownership_status_with(&mut r.list, &r.view.proj, status, &r.sizes)?;
            false
        } else {
            true
        }
    } else {
        false
    };
    let current_positions = u64::from(convert.added)
        + u64::from(convert.off_map)
        + u64::from(convert.unprojectable)
        + u64::from(targets_refused(&r.set))
        + u64::from(targets_malformed(&r.set));
    let mut tb = text_new();
    text_push_str(&mut tb, stamp);
    text_push_str(&mut tb, "  CURRENT POSITIONS ");
    text_push_dec(&mut tb, current_positions, 0);
    text_push_str(&mut tb, " / DRAWN ");
    text_push_dec(&mut tb, u64::from(traffic.drawn), 0);
    let y = i32::try_from(r.cfg.height)
        .unwrap_or(i32::MAX)
        .saturating_sub(STAMP_FROM_BOTTOM_PX)
        .saturating_mul(16);
    let x = i32::try_from(r.cfg.width)
        .unwrap_or(i32::MAX)
        .saturating_sub(STAMP_RIGHT_PX)
        .saturating_mul(16);
    push_text(
        &mut r.list,
        (x, y),
        STAMP_SIZE,
        ALIGN_RIGHT,
        palette::TEXT,
        LAYER_BLOCK,
        text_str(&tb),
    )?;
    Ok(FrameInfo {
        scene,
        traffic,
        convert,
        refused: targets_refused(&r.set),
        malformed: targets_malformed(&r.set),
        stamp_clipped: text_clipped(&tb),
        ownership_clipped,
        safety_stats,
        coast,
    })
}

/// Draws the list into `r.buf`: the static map layers from the cached background while the view,
/// the model and those layers are as they were, the rest over it. The pixels are exactly those of
/// drawing the whole list ([`oa_display::raster::rasterize`]).
pub fn replay_raster(r: &mut Replay) -> Result<(), ReplayError> {
    // The pixels no longer follow the list the incremental state holds, and a frame held for its
    // digest is hashed before the buffer is written.
    incremental_resolve_held(&mut r.inc, &r.spec, &r.buf);
    incremental_invalidate(&mut r.inc);
    let key = StaticKey {
        spec: r.spec,
        view: r.view,
        model: r.model_hash,
    };
    rasterize_cached(
        &r.list,
        &r.spec,
        &mut r.buf,
        &mut r.raster,
        &mut r.static_cache,
        &key,
    )?;
    Ok(())
}

/// [`replay_raster`] drawing only the pixel rows that changed since the last call of this function,
/// when that is possible: the pixels are those of drawing the whole list. Says which rows of the
/// buffer it wrote, so the caller can apply the session's brightness to those and no others, and
/// takes the digest with [`replay_digest_incremental`]. Any other write to the buffer, and a
/// change of `brightness`, makes the next call draw the whole list.
pub fn replay_raster_incremental(
    r: &mut Replay,
    brightness: oa_display::core::profile::Brightness,
) -> Result<Drawn, ReplayError> {
    let key = StaticKey {
        spec: r.spec,
        view: r.view,
        model: r.model_hash,
    };
    Ok(rasterize_incremental(
        &r.list,
        &r.spec,
        &mut r.buf,
        &mut Caches {
            scratch: &mut r.raster,
            cache: &mut r.static_cache,
            key: &key,
        },
        &mut r.inc,
        brightness,
    )?)
}

/// The digest of the buffer, hashing from the saved state above the rows changed since the last
/// digest taken here; `first` is the hasher a whole digest starts from.
pub fn replay_digest_incremental(
    r: &mut Replay,
    first: oa_sha256::core::sha256::Sha256,
) -> Result<oa_sha256::core::sha256::Digest, ReplayError> {
    Ok(frame_digest_incremental(
        &r.spec, &r.buf, &mut r.inc, first,
    )?)
}

/// Makes room to hold frames whose digest is taken later (once; see [`replay_hold_digest`]).
pub fn replay_enable_held_digests(r: &mut Replay) -> Result<(), ReplayError> {
    Ok(incremental_hold_enable(&mut r.inc)?)
}

/// Holds the frame in the buffer for [`replay_take_held_digests`] instead of hashing it; false
/// when nothing more can be held, and the caller hashes it with [`replay_digest_incremental`].
pub fn replay_hold_digest(r: &mut Replay, first: oa_sha256::core::sha256::Sha256) -> bool {
    incremental_hold(&mut r.inc, first)
}

/// A test's way to make the digests of held frames fail.
#[doc(hidden)]
pub fn replay_fail_held_digests(r: &mut Replay, on: bool) {
    incremental_fail_held(&mut r.inc, on);
}

/// How many frames are held for their digest.
pub fn replay_held_digests(r: &Replay) -> usize {
    incremental_held(&r.inc)
}

/// The digests of the held frames, oldest first, as the frames were when held; nothing is held
/// after.
pub fn replay_take_held_digests(
    r: &mut Replay,
) -> [Option<Result<oa_sha256::core::sha256::Digest, ReplayError>>; HELD_MAX] {
    let mut out = std::array::from_fn(|_| None);
    incremental_take(&mut r.inc, &r.spec, &r.buf, &mut out);
    out.map(|d| d.map(|d| d.map_err(ReplayError::from)))
}

/// The list rows the incremental redraw has room for, and its saved digest states (none of either
/// once the background is given up).
pub fn replay_incremental_room(r: &Replay) -> (usize, usize) {
    incremental_room(&r.inc)
}

/// How many incremental redraws drew a band and how many drew the whole list.
pub fn replay_incremental_counts(r: &Replay) -> (u64, u64) {
    incremental_counts(&r.inc)
}

/// How often the background was reused, redrawn and bypassed since the replay was made.
pub fn replay_static_cache_stats(r: &Replay) -> StaticCacheStats {
    static_cache_stats(&r.static_cache)
}

/// Bytes the background buffer holds (one frame).
pub fn replay_static_cache_bytes(r: &Replay) -> usize {
    static_cache_bytes(&r.static_cache)
}

/// Gives up the background and the row order, for a replay that never draws (its list is empty):
/// every later [`replay_raster`] is drawn whole. The tables of the incremental redraw go with it:
/// a band is copied from the background, so with none kept every redraw is whole as well.
pub fn replay_release_static_cache(r: &mut Replay) -> Result<(), ReplayError> {
    let none = FrameSpec {
        width: 0,
        height: 0,
        stride: 0,
    };
    r.static_cache = static_cache_new(&none)?;
    replay_fit_raster_scratch(r)
}

/// Sizes the row order to the list's present capacities. A caller that replaces `r.list` with one
/// of other capacities calls this once, at start; until then a list larger than the old order is
/// drawn whole, with the same pixels.
pub fn replay_fit_raster_scratch(r: &mut Replay) -> Result<(), ReplayError> {
    r.raster = raster_scratch_new(&r.list.caps)?;
    // A band is copied from the cached background; with none kept no band is ever drawn, and the
    // tables that find one are not made.
    r.inc = if static_cache_bytes(&r.static_cache) == 0 {
        incremental_none(&r.spec)
    } else {
        incremental_new(&r.list.caps, &r.spec)?
    };
    Ok(())
}
