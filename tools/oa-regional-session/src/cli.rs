//! Guarded offline session execution and evidence publication (shell, B1/B3/C6).
//! Each successful run is a new directory; COMPLETE is written last. Prefix reconstruction
//! recomputes state and does not claim a live or distributed process checkpoint.

use crate::input::NormalizedEvent;
use crate::input_log::LogInput;
use crate::input_log_file::FileLog;
use crate::runtime::{
    regional_acknowledge_quarantine_before_commit, regional_adaptation_sha256, regional_frame_spec,
    regional_new_from_issued_package_with_audit_checkpoint,
    regional_new_with_profile_and_quarantine_audit_checkpoint, regional_pixels,
    regional_quarantine_stats, QuarantineMaintenanceRequest, RegionalRunProfile,
    DEFAULT_REGIONAL_RUN_PROFILE,
};
use crate::session::{session_cursor_new_with_budget, CutoffBudget};
use crate::surveillance::SurveillanceConfig;
#[cfg(test)]
use crate::surveillance::{FRAME_HEIGHT, FRAME_WIDTH};
use crate::{
    flush_receipt_group, parse_event_line_into, push_event_with_text, session_total_events,
    ReceiptBatch, SessionCursor, SessionError,
};
#[cfg(test)]
use crate::{MAX_EVENTS_PER_RECEIPT, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT};
use oa_airspace::core::model::{self, Model};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
// Debug executables include symbols; hash them incrementally rather than retaining the image.
// 512 MiB (from 256 on 17 Dec 2026, when the session's debug-assertions test executable passed
// 256 MiB): the bound only limits how long the hash reads, since no image is kept.
const MAX_EXECUTABLE_BYTES: usize = 512 * 1024 * 1024;
const MAX_FRAME_REPORT_BYTES: usize = 512 * 1024;
const MAX_SESSION_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_SESSION_SETTINGS_BYTES: usize = 64 * 1024;
const RECORDED_HOUR_FRAME_COLUMNS: &str = "sequence\treceipt_ns\tsource_min_ns\tsource_max_ns\tinput_events\tsurveillance_events\tflight_events\troute_events\tweather_events\tadaptation_events\ttracks\ttracked_flight_rows\tcorrelated_flights\tknown_flight_views\tca_open\tca_closed\tmsaw_open\tmsaw_closed\tmsaw_episode_onsets\tstep_ns\trender_ns\tframe_sha256\tmsaw_markers\tavailable_flight_views_for_runtime_centre\tpositive_address_claims_for_runtime_centre\tmatched_observed_tracks\tunmatched_observed_tracks\tambiguous_observed_tracks\trefused_observed_track_lookups\ttargets_under_banner\tsafety_banner_hidden\tsafety_text_clipped\tdrawn_tracks\tfull_blocks\taltitude_only_blocks\tsymbol_only_targets\tmsaw_markers_omitted\tca_ground_excluded\tca_ground_closed\tmsaw_ground_excluded\tground_transitions_applied\tground_transitions_stale\tground_transitions_unmatched\tphase_candidates_dropped\n";
pub const RECORDED_HOUR_FRAMES: usize = 3_600;
const RECORDED_HOUR_NS: i64 = RECORDED_HOUR_FRAMES as i64 * crate::surveillance::SECOND_NS;
const WARMUP_MAX_NS: i64 = crate::recordings_cli::RECORDED_HOUR_MAX_WARMUP_NS;
const RECORDED_HOUR_MAX_FRAMES: usize =
    RECORDED_HOUR_FRAMES + (WARMUP_MAX_NS / crate::surveillance::SECOND_NS) as usize;

// A7.2: cold CLI choice; synthetic adaptation is always explicit.
pub enum ModelSource {
    Snapshot(PathBuf),
    Synthetic,
    IssuedPackage {
        root: PathBuf,
        expected_manifest_sha256: [u8; 32],
        processor_id: u32,
    },
}

impl ModelSource {
    fn evidence_label(&self) -> &'static str {
        match self {
            Self::Snapshot(_) => "SUPPLIED_UNPINNED_SNAPSHOT",
            Self::Synthetic => "PUBLIC_SYNTHETIC",
            Self::IssuedPackage { .. } => "ISSUED_PACKAGE_PIN_VERIFIED",
        }
    }
}

fn recorded_hour_centre(artcc: &str) -> Result<[u8; 4], String> {
    if artcc.is_empty()
        || artcc.len() > 4
        || !artcc.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err("recorded-hour model centre is missing or invalid".into());
    }
    let mut centre = [0u8; 4];
    centre
        .get_mut(..artcc.len())
        .ok_or("recorded-hour model centre is missing or invalid")?
        .copy_from_slice(artcc.as_bytes());
    if !crate::input::is_valid_centre_code(&centre) {
        return Err("recorded-hour model centre is missing or invalid".into());
    }
    Ok(centre)
}

pub enum MsawSource {
    Disabled,
    Synthetic,
    Manifest(PathBuf),
}

/// Explicit caller-supplied inputs for one in-process manual quarantine handoff. The pinned
/// registry is local role configuration, not authenticated identity.
#[derive(Clone, Debug)]
pub struct QuarantineReleaseOptions {
    pub source: oa_quarantine::InputSource,
    pub identity: oa_quarantine::InputIdentity,
    pub manual_handoff_ref: String,
    pub audit_log: PathBuf,
    pub audit_checkpoint: oa_audit_core::Checkpoint,
    pub principal_registry: oa_audit_core::PrincipalRegistry,
    /// The registry file's bytes, which the pin covers; the input log carries them.
    pub registry_text: Vec<u8>,
    pub principal: u64,
    pub time_ns: u64,
}

/// Persisted CLI profile selection. The absent/default option remains the historical 32-track
/// rendered run; the recorded profile is an explicit bounded high-volume ADS-B replay variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionalCliProfile {
    Default,
    RecordedPeakRendered,
    RecordedHourRendered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionalReviewView {
    ZauOverview,
    ZauDetailed,
    OrdCentered,
}

impl RegionalReviewView {
    pub const fn id(self) -> &'static str {
        match self {
            Self::ZauOverview => "ZAU_OVERVIEW_180NM",
            Self::ZauDetailed => "ZAU_DETAILED_180NM",
            Self::OrdCentered => "ORD_CENTERED_60NM",
        }
    }

    pub const fn map_detail(self) -> &'static str {
        match self {
            Self::ZauOverview => "BOUNDARIES_IFR_AIRPORTS",
            Self::ZauDetailed => "ALL_EXISTING_LAYERS",
            Self::OrdCentered => "EXISTING_ORD_LAYERS",
        }
    }

    pub fn map_layers(self) -> oa_display::core::scene::Layers {
        let mut layers = oa_display::core::scene::layers_all();
        if self == Self::ZauOverview {
            layers.high_airways = false;
            layers.low_airways = false;
            layers.vors = false;
            layers.fixes = false;
            layers.rings = false;
        }
        layers
    }

    pub const fn ifr_airports_only(self) -> bool {
        matches!(self, Self::ZauOverview)
    }

    pub const fn fixes_to_view_range(self) -> bool {
        matches!(self, Self::ZauDetailed)
    }
}

pub fn resolve_regional_review_view(
    model: &Model,
    view: RegionalReviewView,
) -> Result<SurveillanceConfig, String> {
    if model.meta.artcc != "ZAU" {
        return Err("review view requires a ZAU adaptation model".into());
    }
    match view {
        RegionalReviewView::ZauOverview | RegionalReviewView::ZauDetailed => {
            Ok(SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            })
        }
        RegionalReviewView::OrdCentered => review_ord_airport_config(model),
    }
}

fn review_ord_airport_config(model: &Model) -> Result<SurveillanceConfig, String> {
    let count = model.points.kind.len();
    if model.points.lat.len() != count
        || model.points.lon.len() != count
        || model.points.ident.len() != count
        || model.points.alt_ident.len() != count
    {
        return Err("review model airport geometry columns are inconsistent".into());
    }
    let mut selected = None;
    for row in 0..count {
        if model.points.kind.get(row) != Some(&model::point_kind::AIRPORT) {
            continue;
        }
        let ident_ix = *model
            .points
            .ident
            .get(row)
            .ok_or("review airport identifier column is inconsistent")?;
        let ident = model::str_at(&model.strings, ident_ix)
            .ok_or("review airport identifier is malformed")?;
        let alt_ix = *model
            .points
            .alt_ident
            .get(row)
            .ok_or("review airport alternate identifier column is inconsistent")?;
        let alternate = if alt_ix == model::StrIx::NONE {
            None
        } else {
            Some(model::str_at(&model.strings, alt_ix).ok_or("review airport alias is malformed")?)
        };
        if !matches!(ident, "KORD" | "ORD") && !matches!(alternate, Some("KORD" | "ORD")) {
            continue;
        }
        if selected.is_some() {
            return Err("review model has multiple ORD/KORD airport points".into());
        }
        let latitude = *model
            .points
            .lat
            .get(row)
            .ok_or("review airport latitude column is inconsistent")?;
        let longitude = *model
            .points
            .lon
            .get(row)
            .ok_or("review airport longitude column is inconsistent")?;
        if !(-900_000_000..=900_000_000).contains(&latitude)
            || !(-1_800_000_000..=1_800_000_000).contains(&longitude)
            || latitude.abs() == 900_000_000
        {
            return Err("review model ORD/KORD airport coordinates are invalid".into());
        }
        selected = Some((latitude, longitude));
    }
    let (centre_lat_e7, centre_lon_e7) =
        selected.ok_or("review model has no ORD/KORD airport point")?;
    Ok(SurveillanceConfig {
        centre_lat_e7,
        centre_lon_e7,
        range_nm: 60.0,
    })
}

/// Half-open source interval for one whole-second replay window up to 3,600 frames. The importer
/// ceiling-rounds source receipts, so corresponding render cutoffs are `(start_ns, end_ns]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedHourWindow {
    pub start_ns: i64,
    pub end_ns: i64,
    pub warmup_start_ns: Option<i64>,
}

impl RecordedHourWindow {
    pub fn new(start_ns: i64, end_ns: i64) -> Result<Self, String> {
        Self::new_with_warmup(start_ns, end_ns, None)
    }

    pub fn new_with_warmup(
        start_ns: i64,
        end_ns: i64,
        warmup_start_ns: Option<i64>,
    ) -> Result<Self, String> {
        let duration_ns = end_ns.checked_sub(start_ns);
        if start_ns < 0
            || end_ns <= start_ns
            || start_ns % crate::surveillance::SECOND_NS != 0
            || end_ns % crate::surveillance::SECOND_NS != 0
            || duration_ns.is_none_or(|duration| duration > RECORDED_HOUR_NS)
        {
            return Err(
                "recorded-hour window must be a whole-second interval up to one hour".into(),
            );
        }
        if let Some(warmup_start) = warmup_start_ns {
            let warmup_duration = start_ns.checked_sub(warmup_start);
            if warmup_start < 0
                || warmup_start % crate::surveillance::SECOND_NS != 0
                || warmup_duration.is_none_or(|duration| !(0..=WARMUP_MAX_NS).contains(&duration))
            {
                return Err(
                    "recorded-hour warmup must be whole-second and within ten minutes".into(),
                );
            }
        }
        Ok(Self {
            start_ns,
            end_ns,
            warmup_start_ns,
        })
    }

    pub fn frame_count(self) -> usize {
        ((self.end_ns - self.start_ns) / crate::surveillance::SECOND_NS) as usize
    }

    fn warmup_frame_count(self) -> usize {
        self.warmup_start_ns.map_or(0, |warmup_start| {
            ((self.start_ns - warmup_start) / crate::surveillance::SECOND_NS) as usize
        })
    }

    fn replay_start_ns(self) -> i64 {
        self.warmup_start_ns.unwrap_or(self.start_ns)
    }

    fn replay_frame_count(self) -> usize {
        self.warmup_frame_count() + self.frame_count()
    }

    fn is_warmup_tick(self, receipt_ns: i64) -> bool {
        self.warmup_start_ns.is_some() && receipt_ns <= self.start_ns
    }
}

/// Bounded shell selections for one run. The hour window is mandatory only for its profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionalSessionOptions {
    pub profile: RegionalCliProfile,
    pub recorded_hour: Option<RecordedHourWindow>,
    pub review_view: Option<RegionalReviewView>,
    pub display: DisplayOptions,
    /// The route conformance settings (OA-FLT-062); `None` leaves the feature off.
    pub route_conform: Option<crate::route_conform::RouteConformSetup>,
    /// The converging-runway ghost config (OA-DSP-130), read and checked by the caller; `None`
    /// leaves the feature off and the session as it was, byte for byte.
    pub crda: Option<crate::crda_session::CrdaConfig>,
    /// The Mode C intruder alert config (OA-DSP-134), read and checked by the caller; `None`
    /// leaves the feature off and the session as it was, byte for byte.
    pub mci: Option<crate::mci_session::MciConfig>,
    /// The facility's beacon code bank file (OA-FLT-065), read and checked by the caller; `None`
    /// leaves the feature off and the session as it was, byte for byte.
    pub code_bank: Option<crate::code_bank_session::CodeBankConfig>,
    /// The special use area file (OA-DSP-136), read and checked by the caller; `None` leaves the
    /// feature off and the session as it was, byte for byte.
    pub sua: Option<crate::sua::SuaConfig>,
    /// The wake cue config (OA-DSP-155), read and checked by the caller; `None` leaves the feature
    /// off and the session as it was, byte for byte.
    pub wake: Option<crate::wake_session::WakeConfig>,
    /// The 3 NM separation settings (OA-CA-090, OA-CA-091), read and checked by the caller;
    /// `None` leaves the default and no status, and the session as it was, byte for byte.
    pub separation: Option<crate::separation_mode::SeparationSettings>,
}

/// The frame size and the viewing position of a run (OA-DSP-127). Both absent is today's 1200 x 604
/// frame at today's sizes. The position is logged as record 25 when the run has an input log, so
/// a replay takes it from the log; the frame size is an option of the replay as well.
// A7.2: cold command-line configuration, size guard waived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayOptions {
    pub frame_size: Option<(u32, u32)>,
    pub position: Option<oa_scope_replay::position::PositionSettings>,
}

pub const fn regional_cli_profile_id(profile: RegionalCliProfile) -> &'static str {
    match profile {
        RegionalCliProfile::Default => "DEFAULT_V1",
        RegionalCliProfile::RecordedPeakRendered => "RECORDED_PEAK_RENDERED_V1",
        RegionalCliProfile::RecordedHourRendered => "RECORDED_HOUR_RENDERED_V2",
    }
}

pub fn regional_cli_runtime_profile(profile: RegionalCliProfile) -> RegionalRunProfile {
    match profile {
        RegionalCliProfile::Default => DEFAULT_REGIONAL_RUN_PROFILE,
        RegionalCliProfile::RecordedPeakRendered => RegionalRunProfile::recorded_peak_rendered(),
        RegionalCliProfile::RecordedHourRendered => {
            let mut profile = RegionalRunProfile::recorded_hour_rendered();
            profile.surveillance.tracker_timing =
                crate::surveillance::TrackerTimingProfile::ArchivedFixed10_30_120V1;
            profile
        }
    }
}

pub fn read_guarded(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let (file, len) = oa_sealed::open_regular(path).map_err(|e| format!("guarded input: {e}"))?;
    let cap = u64::try_from(max).map_err(|_| "byte limit width")?;
    if len > cap {
        return Err("input exceeds byte limit".into());
    }
    let mut bytes = Vec::new();
    file.take(cap.checked_add(1).ok_or("byte limit overflow")?)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > max {
        return Err("input grew beyond byte limit".into());
    }
    Ok(bytes)
}

/// Reads persisted settings only when the session manifest and completion marker bind them.
pub fn verify_session_settings(output: &Path) -> Result<Vec<u8>, String> {
    let manifest = read_guarded(&output.join("manifest.tsv"), MAX_SESSION_MANIFEST_BYTES)?;
    let complete = read_guarded(&output.join("COMPLETE"), 128)?;
    let expected_complete = format!("{}\n", oa_sha256::to_hex(&oa_sha256::sha256(&manifest)));
    if complete != expected_complete.as_bytes() {
        return Err("session completion marker does not bind manifest".into());
    }
    let manifest = std::str::from_utf8(&manifest).map_err(|e| {
        format!(
            "{}: line {} is not UTF-8",
            output.join("manifest.tsv").display(),
            crate::input::utf8_error_line(&manifest, &e)
        )
    })?;
    if !matches!(
        manifest.lines().next(),
        Some("OA_REGIONAL_MANIFEST\t1" | "OA_REGIONAL_HOUR_MANIFEST\t1")
    ) {
        return Err("unsupported session manifest".into());
    }
    let mut settings_digest = None;
    for line in manifest.lines() {
        if let Some(value) = line.strip_prefix("settings_sha256\t") {
            if settings_digest.replace(value).is_some() {
                return Err("duplicate settings digest".into());
            }
        }
    }
    let expected = settings_digest.ok_or("missing settings digest")?;
    let settings = read_guarded(&output.join("settings.tsv"), MAX_SESSION_SETTINGS_BYTES)?;
    if expected != oa_sha256::to_hex(&oa_sha256::sha256(&settings)) {
        return Err("session settings digest mismatch".into());
    }
    Ok(settings)
}

pub(crate) fn hash_guarded(path: &Path, max: usize) -> Result<[u8; 32], String> {
    let (file, len) = oa_sealed::open_regular(path).map_err(|e| format!("guarded input: {e}"))?;
    let cap = u64::try_from(max).map_err(|_| "byte limit width")?;
    if len > cap {
        return Err("executable exceeds byte limit".into());
    }
    let limit = cap.checked_add(1).ok_or("byte limit overflow")?;
    let mut reader = file.take(limit);
    let digest = oa_sha256::sha256_reader(&mut reader).map_err(|e| e.to_string())?;
    let read = limit
        .checked_sub(reader.limit())
        .ok_or("hash read count overflow")?;
    if read != len || read > cap {
        return Err("executable length changed while hashing".into());
    }
    Ok(digest)
}

#[cfg(test)]
fn fill_recorded_hour_ticks(
    batches: Vec<ReceiptBatch>,
    window: RecordedHourWindow,
) -> Result<Vec<ReceiptBatch>, String> {
    let mut pending = batches.into_iter().peekable();
    let frame_count = window.frame_count();
    let mut ticks = Vec::with_capacity(frame_count);
    for second in 0..frame_count {
        let receipt_ns = window.start_ns + (second as i64 + 1) * crate::surveillance::SECOND_NS;
        match pending.peek() {
            Some(batch) if batch.receipt_ns < receipt_ns => {
                return Err("recorded-hour input contains an unordered or off-grid cutoff".into());
            }
            Some(batch) if batch.receipt_ns == receipt_ns => {
                ticks.push(pending.next().ok_or("recorded-hour batch disappeared")?);
            }
            _ => ticks.push(ReceiptBatch {
                route_text: Default::default(),
                receipt_ns,
                source_clock_regressions: 0,
                events: Vec::new(),
            }),
        }
    }
    if pending.next().is_some() {
        return Err(
            "recorded-hour input contains a cutoff outside its right-closed frame grid".into(),
        );
    }
    Ok(ticks)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RecordedHourInputCounts {
    warmup_events: u64,
    display_events: u64,
}

/// Whether a row that did not parse is set aside (its content is invalid) or stops the run (it
/// breaks the log's own time guards), as in the ordinary reader.
fn row_set_aside(error: crate::input::InputError) -> Result<crate::input::InputError, String> {
    match error {
        crate::input::InputError::SealedTimestamp
        | crate::input::InputError::SourceAfterReceipt => Err(format!("input: {error:?}")),
        kind => Ok(kind),
    }
}

/// The recorded-hour frame a row set aside after the event received at `receipt_ns` is shown on:
/// the frame that event closes, as the ordinary reader shows it with the receipt group before it.
fn set_aside_frame(window: RecordedHourWindow, receipt_ns: Option<i64>) -> usize {
    let Some(receipt_ns) = receipt_ns else {
        return 0;
    };
    let ticks = (receipt_ns - window.replay_start_ns()) / crate::surveillance::SECOND_NS;
    usize::try_from(ticks.saturating_sub(1)).unwrap_or(0)
}

fn validate_recorded_hour_input(
    text: &str,
    window: RecordedHourWindow,
    max_events: usize,
    budget: CutoffBudget,
    aside: &mut crate::operator::SetAsideRows,
) -> Result<RecordedHourInputCounts, String> {
    let mut cursor = session_cursor_new_with_budget(max_events, budget)
        .map_err(|error| format!("session profile event capacity: {error:?}"))?;
    let mut counts = RecordedHourInputCounts::default();
    let mut last_receipt_ns = None;
    let mut row_text = crate::input::RouteTexts::new();
    for (index, row) in text.lines().enumerate().skip(1) {
        if row.is_empty() {
            continue;
        }
        row_text.clear();
        let event = match parse_event_line_into(row, &mut row_text) {
            Ok(event) => event,
            Err(error) => {
                let kind = row_set_aside(error)?;
                if aside.rows.len() < crate::runtime::MAX_REJECTED_ROWS {
                    let line = u64::try_from(index + 1).unwrap_or(u64::MAX);
                    let before = set_aside_frame(window, last_receipt_ns);
                    aside
                        .rows
                        .push((crate::runtime::RejectedRow { line, kind }, before));
                } else {
                    aside.unlisted = aside.unlisted.saturating_add(1);
                }
                continue;
            }
        };
        if !recorded_hour_cutoff_admitted(event.receipt_ns, window) {
            continue;
        }
        last_receipt_ns = Some(event.receipt_ns);
        let offset = event.receipt_ns - window.start_ns;
        if offset % crate::surveillance::SECOND_NS != 0 {
            return Err("recorded-hour input receipt is not on a one-second frame boundary".into());
        }
        let warmup = window.is_warmup_tick(event.receipt_ns);
        // An event over its source's share of the total is dropped and counted with the rows
        // refused but not listed (OA-TRK-451); it is not an admitted event.
        match push_event_with_text(&mut cursor, event, &row_text) {
            Ok(_completed_group) => {}
            Err(SessionError::SourceShareFull) => {
                aside.unlisted = aside.unlisted.saturating_add(1);
                continue;
            }
            Err(error) => return Err(format!("input order: {error:?}")),
        }
        let count = if warmup {
            &mut counts.warmup_events
        } else {
            &mut counts.display_events
        };
        *count = count
            .checked_add(1)
            .ok_or("recorded-hour event count overflow")?;
    }
    let _final_group =
        flush_receipt_group(&mut cursor).map_err(|error| format!("input order: {error:?}"))?;
    let admitted_events = counts
        .warmup_events
        .checked_add(counts.display_events)
        .ok_or("recorded-hour event count overflow")?;
    if counts.display_events == 0 {
        return Err("recorded-hour input has no admitted events".into());
    }
    if session_total_events(&cursor) != admitted_events {
        return Err("recorded-hour input accounting is inconsistent".into());
    }
    Ok(counts)
}

struct RecordedHourTickStream<'a> {
    rows: std::iter::Skip<std::str::Lines<'a>>,
    cursor: SessionCursor,
    window: RecordedHourWindow,
    pending: Option<ReceiptBatch>,
    next_frame: usize,
    exhausted: bool,
}

impl<'a> RecordedHourTickStream<'a> {
    fn new(
        text: &'a str,
        window: RecordedHourWindow,
        max_events: usize,
        budget: CutoffBudget,
    ) -> Result<Self, String> {
        let cursor = session_cursor_new_with_budget(max_events, budget)
            .map_err(|error| format!("session profile event capacity: {error:?}"))?;
        Ok(Self {
            rows: text.lines().skip(1),
            cursor,
            window,
            pending: None,
            next_frame: 0,
            exhausted: false,
        })
    }

    fn next_batch(&mut self) -> Result<Option<ReceiptBatch>, String> {
        if self.next_frame >= self.window.replay_frame_count() {
            return Ok(None);
        }
        let tick_ns = self.window.replay_start_ns()
            + (self.next_frame as i64 + 1) * crate::surveillance::SECOND_NS;
        self.next_frame += 1;
        loop {
            if let Some(batch) = self.pending.take() {
                if batch.receipt_ns < tick_ns {
                    return Err("recorded-hour stream missed a receipt frame".into());
                }
                if batch.receipt_ns == tick_ns {
                    return Ok(Some(batch));
                }
                self.pending = Some(batch);
                return Ok(Some(empty_receipt_batch(tick_ns)));
            }
            if self.exhausted {
                return Ok(Some(empty_receipt_batch(tick_ns)));
            }
            match self.rows.next() {
                Some("") => continue,
                Some(row) => {
                    // The preflight set aside every row that does not parse; the same rows are
                    // passed over here, and only the log's own guards stop the stream.
                    let mut row_text = crate::input::RouteTexts::new();
                    let event = match parse_event_line_into(row, &mut row_text) {
                        Ok(event) => event,
                        Err(error) => {
                            row_set_aside(error)?;
                            continue;
                        }
                    };
                    if !recorded_hour_cutoff_admitted(event.receipt_ns, self.window) {
                        continue;
                    }
                    let offset = event.receipt_ns - self.window.start_ns;
                    if offset % crate::surveillance::SECOND_NS != 0 {
                        return Err(
                            "recorded-hour input receipt is not on a one-second frame boundary"
                                .into(),
                        );
                    }
                    // Dropped here as the preflight dropped it (OA-TRK-451).
                    self.pending = match push_event_with_text(&mut self.cursor, event, &row_text) {
                        Ok(pending) => pending,
                        Err(SessionError::SourceShareFull) => continue,
                        Err(error) => return Err(format!("input order: {error:?}")),
                    };
                }
                None => {
                    self.exhausted = true;
                    self.pending = flush_receipt_group(&mut self.cursor)
                        .map_err(|error| format!("input order: {error:?}"))?;
                }
            }
        }
    }
}

fn empty_receipt_batch(receipt_ns: i64) -> ReceiptBatch {
    ReceiptBatch {
        receipt_ns,
        source_clock_regressions: 0,
        events: Vec::new(),
        route_text: crate::input::RouteTexts::new(),
    }
}

fn recorded_hour_cutoff_admitted(receipt_ns: i64, window: RecordedHourWindow) -> bool {
    receipt_ns > window.replay_start_ns() && receipt_ns <= window.end_ns
}

fn recorded_hour_batch_is_display(window: RecordedHourWindow, batch: &ReceiptBatch) -> bool {
    !window.is_warmup_tick(batch.receipt_ns)
}

#[derive(Default)]
struct RecordedHourSummary {
    tracks_total: u64,
    tracks_peak: u32,
    low_quality_total: u64,
    low_quality_peak: u32,
    tentative_total: u64,
    tentative_peak: u32,
    ca_episode_onsets: u64,
    msaw_episode_onsets: u64,
    msaw_caution_onsets: u64,
    msaw_warning_onsets: u64,
    cutoff_measurement_events_peak: u64,
    cutoff_clear_events_peak: u64,
    cutoff_non_applicable_phase_events_peak: u64,
    cutoff_non_applicable_phase_audit_retained_peak: u64,
    cutoff_non_applicable_phase_dropped_peak: u64,
    tracks_not_shown_total: u64,
    live_without_row_total: u64,
    tracks_dropped_total: u64,
    alerting_track_dropped_total: u64,
    source_clock_regressions_total: u64,
    /// The tracker's counters as of the newest frame.
    final_tracker_stats: oa_track::TrackerStats,
}

impl RecordedHourSummary {
    /// The low-quality and tentative counts, the track-loss counts and the tracker's counters of
    /// one frame; every other field is left at zero.
    fn counts_of(
        frame: &crate::surveillance::SurveillanceFrame,
        source_clock_regressions: u64,
    ) -> Self {
        let loss = &frame.track_loss;
        Self {
            tracks_not_shown_total: u64::from(loss.tracks_not_shown),
            live_without_row_total: u64::from(loss.live_without_row),
            tracks_dropped_total: u64::from(loss.tracks_dropped),
            alerting_track_dropped_total: u64::from(loss.alerting_track_dropped),
            source_clock_regressions_total: source_clock_regressions,
            final_tracker_stats: frame.tracker_stats,
            low_quality_total: u64::from(frame.low_quality_tracks),
            low_quality_peak: frame.low_quality_tracks,
            tentative_total: u64::from(frame.tentative_tracks),
            tentative_peak: frame.tentative_tracks,
            ..Self::default()
        }
    }
}

fn event_source_bounds(events: &[NormalizedEvent]) -> (Option<i64>, Option<i64>) {
    let mut minimum = None;
    let mut maximum = None;
    for event in events {
        minimum = Some(minimum.map_or(event.source_ns, |value: i64| value.min(event.source_ns)));
        maximum = Some(maximum.map_or(event.source_ns, |value: i64| value.max(event.source_ns)));
    }
    (minimum, maximum)
}

/// A product's availability as the index prints it.
fn product_text(product: crate::surveillance::ProductAvailability) -> String {
    use crate::surveillance::{ProductAvailability, ProductUnavailableReason};
    match product {
        ProductAvailability::Available => "AVAILABLE".to_owned(),
        ProductAvailability::NotConfigured => "NOT_CONFIGURED".to_owned(),
        ProductAvailability::Withheld(reason) => format!(
            "WITHHELD_{}",
            match reason {
                ProductUnavailableReason::OperatorSelectedFlightDataOnly =>
                    "OPERATOR_FLIGHT_DATA_ONLY",
                ProductUnavailableReason::SurveillanceFeedUnavailable => "SURVEILLANCE_FEED",
                ProductUnavailableReason::FusionUnavailable => "FUSION_UNAVAILABLE",
                ProductUnavailableReason::TrackingFailed => "TRACKING_FAILED",
            }
        ),
    }
}

/// The TRACK feed's state as the index prints it.
fn feed_state_text(state: oa_display::core::safety::FeedState) -> String {
    use oa_display::core::safety::FeedState;
    match state {
        FeedState::Live => "LIVE".to_owned(),
        FeedState::Slow { age_ms } => format!("SLOW_{age_ms}_MS"),
        FeedState::Lost { age_ms } => format!("LOST_{age_ms}_MS"),
        FeedState::NoMessageSeen => "NO_MESSAGE_SEEN".to_owned(),
        FeedState::RejectedInput { count } => format!("REJECTED_INPUT_{count}"),
        FeedState::ClockMismatch => "CLOCK_MISMATCH".to_owned(),
        FeedState::SlowAgeOverflow => "SLOW_AGE_OVERFLOW".to_owned(),
        FeedState::LostAgeOverflow => "LOST_AGE_OVERFLOW".to_owned(),
        FeedState::Disconnected => "DISCONNECTED".to_owned(),
        FeedState::CoverageLimited => "COVERAGE_LIMITED".to_owned(),
        FeedState::InvalidHealth => "INVALID_HEALTH".to_owned(),
        FeedState::RegistrationSuspect { events } => format!("REGISTRATION_SUSPECT_{events}"),
        FeedState::RegistrationNotConverging { events } => {
            format!("REGISTRATION_NOT_CONVERGING_{events}")
        }
        FeedState::RegistrationMore { radars } => format!("REGISTRATION_MORE_{radars}"),
        FeedState::NoticesMore { notices } => format!("NOTICES_MORE_{notices}"),
    }
}

/// The frame index columns after the ground audit, by name and value: the TRACK feed state, the
/// products' availability and withheld counts, source clock regressions, targets off the map,
/// the conflict-alert work and input shortfalls, the tracks the nets or the scope did not see and
/// the tracks lost, then every tracker counter cumulative and as this frame's change.
fn recorded_hour_extra_columns(
    frame: &crate::surveillance::SurveillanceFrame,
    source_clock_regressions: u64,
) -> Vec<(String, String)> {
    let track_feed = frame
        .feeds
        .iter()
        .find(|feed| feed.name.starts_with(b"TRACK\0"))
        .map_or_else(
            || "UNAVAILABLE".to_owned(),
            |feed| feed_state_text(feed.state),
        );
    let loss = &frame.track_loss;
    let mut columns: Vec<(String, String)> = [
        ("track_feed_state", track_feed),
        ("track_product", product_text(frame.track_product)),
        ("ca_product", product_text(frame.ca_product)),
        ("msaw_product", product_text(frame.msaw_product)),
        (
            "surveillance_withheld",
            u8::from(frame.surveillance_withheld).to_string(),
        ),
        ("withheld_tracks", frame.withheld_tracks.to_string()),
        ("withheld_alerts", frame.withheld_alerts.to_string()),
        ("withheld_ca_records", frame.withheld_ca_records.to_string()),
        (
            "withheld_msaw_records",
            frame.withheld_msaw_records.to_string(),
        ),
        (
            "source_clock_regressions",
            source_clock_regressions.to_string(),
        ),
        ("off_map", frame.off_map.to_string()),
        ("ca_work_short", frame.ca_work_short.to_string()),
        ("ca_input_short", frame.ca_input_short.to_string()),
        ("tracks_not_shown", loss.tracks_not_shown.to_string()),
        ("tracks_not_shown_basis", loss.basis.text().to_owned()),
        ("live_without_row", loss.live_without_row.to_string()),
        ("tracks_dropped", loss.tracks_dropped.to_string()),
        (
            "alerting_track_dropped",
            loss.alerting_track_dropped.to_string(),
        ),
        (
            "alert_track_lost_shown",
            loss.alert_track_lost.len().to_string(),
        ),
        (
            "altitude_deviation_tracks",
            frame.traffic_stats.as_ref().map_or_else(
                || "UNAVAILABLE".to_owned(),
                |stats| stats.altitude_deviation_tracks.to_string(),
            ),
        ),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();
    columns.extend(crate::track_counts::tracker_count_columns(
        &frame.tracker_stats,
        &frame.tracker_stats_delta,
    ));
    columns
}

/// The names of [`recorded_hour_extra_columns`], which do not depend on a frame.
fn recorded_hour_extra_names() -> Vec<String> {
    let none = oa_track::TrackerStats::default();
    let mut names: Vec<String> = [
        "track_feed_state",
        "track_product",
        "ca_product",
        "msaw_product",
        "surveillance_withheld",
        "withheld_tracks",
        "withheld_alerts",
        "withheld_ca_records",
        "withheld_msaw_records",
        "source_clock_regressions",
        "off_map",
        "ca_work_short",
        "ca_input_short",
        "tracks_not_shown",
        "tracks_not_shown_basis",
        "live_without_row",
        "tracks_dropped",
        "alerting_track_dropped",
        "alert_track_lost_shown",
        "altitude_deviation_tracks",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    names.extend(
        crate::track_counts::tracker_count_columns(&none, &none)
            .into_iter()
            .map(|(name, _)| name),
    );
    names
}

/// The frame index header: the base columns and the tracker and track-loss columns.
fn recorded_hour_frame_columns() -> String {
    let mut header = RECORDED_HOUR_FRAME_COLUMNS
        .trim_end_matches('\n')
        .to_owned();
    for name in recorded_hour_extra_names() {
        header.push('\t');
        header.push_str(&name);
    }
    header.push('\n');
    header
}

/// Conflict alerts, open or closed, that began at this frame's receipt time.
fn ca_episode_onsets(frame: &crate::surveillance::SurveillanceFrame, receipt_ns: i64) -> usize {
    frame
        .ca_open
        .iter()
        .chain(frame.ca_closed.iter())
        .filter(|alert| alert.start_ns == receipt_ns)
        .count()
}

fn recorded_hour_frame_row(
    frame: &crate::runtime::RegionalFrame,
    batch: &ReceiptBatch,
    step_ns: u64,
    render_ns: u64,
    image_sha: &[u8; 32],
) -> (String, RecordedHourSummary) {
    let (source_min, source_max) = event_source_bounds(&batch.events);
    let msaw_open = frame
        .surveillance
        .msaw
        .as_ref()
        .map_or(0, |msaw| msaw.open.len());
    let msaw_closed = frame
        .surveillance
        .msaw
        .as_ref()
        .map_or(0, |msaw| msaw.closed.len());
    let msaw_episode_onsets = frame
        .surveillance
        .msaw
        .as_ref()
        .map(|msaw| {
            msaw.open
                .iter()
                .chain(msaw.closed.iter())
                .filter(|alert| alert.start_ns == batch.receipt_ns)
                .count()
        })
        .unwrap_or(0);
    let ca_episode_onsets = ca_episode_onsets(&frame.surveillance, batch.receipt_ns);
    let (msaw_caution_onsets, msaw_warning_onsets) = frame
        .surveillance
        .msaw
        .as_ref()
        .map(|msaw| {
            let alerts = msaw.open.iter().chain(msaw.closed.iter());
            let caution = alerts
                .clone()
                .filter(|alert| alert.caution_ns == Some(batch.receipt_ns))
                .count();
            let warning = alerts
                .filter(|alert| alert.warning_ns == Some(batch.receipt_ns))
                .count();
            (caution, warning)
        })
        .unwrap_or((0, 0));
    let tracks = u32::try_from(frame.surveillance.tracks.len()).unwrap_or(u32::MAX);
    let correlated = frame
        .flights
        .iter()
        .filter(|row| row.view.is_some())
        .count();
    let [surveillance_events, flight_events, route_events, weather_events, adaptation_events] =
        frame.input.source_events;
    let source_min = source_min.map_or_else(|| "NONE".to_owned(), |value| value.to_string());
    let source_max = source_max.map_or_else(|| "NONE".to_owned(), |value| value.to_string());
    let safety_value = |read: fn(&oa_display::core::safety::SafetyStats) -> u32| {
        frame
            .surveillance
            .safety_stats
            .as_ref()
            .map_or_else(|| "UNAVAILABLE".to_owned(), |stats| read(stats).to_string())
    };
    let traffic_value = |read: fn(&oa_display::core::traffic::TrafficStats) -> u32| {
        frame
            .surveillance
            .traffic_stats
            .as_ref()
            .map_or_else(|| "UNAVAILABLE".to_owned(), |stats| read(stats).to_string())
    };
    let row = format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        frame.sequence,
        batch.receipt_ns,
        source_min,
        source_max,
        batch.events.len(),
        surveillance_events,
        flight_events,
        route_events,
        weather_events,
        adaptation_events,
        tracks,
        frame.flights.len(),
        correlated,
        frame.flight_data.len(),
        frame.surveillance.ca_open.len(),
        frame.surveillance.ca_closed.len(),
        msaw_open,
        msaw_closed,
        msaw_episode_onsets,
        step_ns,
        render_ns,
        oa_sha256::to_hex(image_sha),
        frame
            .surveillance
            .msaw_markers
            .map_or(0, |stats| stats.warning + stats.caution),
        frame
            .flight_correlation
            .available_flight_views_for_runtime_centre,
        frame
            .flight_correlation
            .positive_address_claims_for_runtime_centre,
        frame.flight_correlation.matched_observed_tracks,
        frame.flight_correlation.unmatched_observed_tracks,
        frame.flight_correlation.ambiguous_observed_tracks,
        frame.flight_correlation.refused_observed_track_lookups,
        safety_value(|stats| stats.targets_under_banner),
        safety_value(|stats| stats.banner_hidden),
        safety_value(|stats| stats.text_clipped),
        frame.surveillance.displayed,
        traffic_value(|stats| stats.full_blocks),
        traffic_value(|stats| stats.altitude_only_blocks),
        traffic_value(|stats| stats.symbol_only_targets),
        frame
            .surveillance
            .msaw_markers
            .map_or(0, |stats| stats.omitted),
    );
    let mut row =
        recorded_hour_ground_audit(row, &frame.surveillance, frame.phase_candidates_dropped);
    row.truncate(row.trim_end_matches('\n').len());
    for (_, value) in
        recorded_hour_extra_columns(&frame.surveillance, batch.source_clock_regressions)
    {
        row.push('\t');
        row.push_str(&value);
    }
    row.push('\n');
    (
        row,
        RecordedHourSummary {
            tracks_total: tracks as u64,
            tracks_peak: tracks,
            ca_episode_onsets: ca_episode_onsets as u64,
            msaw_episode_onsets: msaw_episode_onsets as u64,
            msaw_caution_onsets: msaw_caution_onsets as u64,
            msaw_warning_onsets: msaw_warning_onsets as u64,
            cutoff_measurement_events_peak: frame.cutoff_audit.measurement_events,
            cutoff_clear_events_peak: frame.cutoff_audit.clear_events,
            cutoff_non_applicable_phase_events_peak: frame.cutoff_audit.non_applicable_phase_events,
            cutoff_non_applicable_phase_audit_retained_peak: frame
                .cutoff_audit
                .non_applicable_phase_audit_retained,
            cutoff_non_applicable_phase_dropped_peak: frame
                .cutoff_audit
                .non_applicable_phase_dropped,
            ..RecordedHourSummary::counts_of(&frame.surveillance, batch.source_clock_regressions)
        },
    )
}

fn recorded_hour_ground_audit(
    row: String,
    frame: &crate::surveillance::SurveillanceFrame,
    phase_candidates_dropped: u64,
) -> String {
    let msaw_ground_excluded = frame
        .msaw
        .as_ref()
        .and_then(|msaw| msaw.stats.as_ref())
        .map_or_else(
            || "UNAVAILABLE".to_owned(),
            |stats| stats.ground_excluded.to_string(),
        );
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        row.trim_end_matches('\n'),
        frame.ca_stats.ground_excluded,
        frame.ca_stats.ground_closed,
        msaw_ground_excluded,
        frame.ground_transitions_applied,
        frame.ground_transitions_stale,
        frame.ground_transitions_unmatched,
        phase_candidates_dropped,
    )
}

fn recorded_hour_compact_frame_report(row: &str) -> Result<String, String> {
    const FIELDS: [(&str, usize); 42] = [
        ("sequence", 0),
        ("receipt_ns", 1),
        ("source_min_ns", 2),
        ("source_max_ns", 3),
        ("input_events", 4),
        ("surveillance_events", 5),
        ("flight_events", 6),
        ("route_events", 7),
        ("weather_events", 8),
        ("adaptation_events", 9),
        ("tracks", 10),
        ("tracked_flight_rows", 11),
        ("correlated_flights", 12),
        ("known_flight_views", 13),
        ("ca_open", 14),
        ("ca_closed", 15),
        ("msaw_open", 16),
        ("msaw_closed", 17),
        ("msaw_episode_onsets", 18),
        ("frame_sha256", 21),
        ("msaw_markers", 22),
        ("available_flight_views_for_runtime_centre", 23),
        ("positive_address_claims_for_runtime_centre", 24),
        ("matched_observed_tracks", 25),
        ("unmatched_observed_tracks", 26),
        ("ambiguous_observed_tracks", 27),
        ("refused_observed_track_lookups", 28),
        ("targets_under_banner", 29),
        ("safety_banner_hidden", 30),
        ("safety_text_clipped", 31),
        ("drawn_tracks", 32),
        ("full_blocks", 33),
        ("altitude_only_blocks", 34),
        ("symbol_only_targets", 35),
        ("msaw_markers_omitted", 36),
        ("ca_ground_excluded", 37),
        ("ca_ground_closed", 38),
        ("msaw_ground_excluded", 39),
        ("ground_transitions_applied", 40),
        ("ground_transitions_stale", 41),
        ("ground_transitions_unmatched", 42),
        ("phase_candidates_dropped", 43),
    ];
    let values = row.trim_end_matches('\n').split('\t').collect::<Vec<_>>();
    let mut report = String::from("OA_REGIONAL_FRAME_COMPACT\t1\n");
    // The columns after the ground audit are all in the report, under their index names.
    let extra_start = RECORDED_HOUR_FRAME_COLUMNS.split('\t').count();
    for (offset, name) in recorded_hour_extra_names().iter().enumerate() {
        let value = values
            .get(extra_start + offset)
            .ok_or("recorded-hour frame row is missing a track count field")?;
        report.push_str(name);
        report.push('\t');
        report.push_str(value);
        report.push('\n');
    }
    for (name, index) in FIELDS {
        let value = values
            .get(index)
            .ok_or("recorded-hour frame row is missing a compact field")?;
        report.push_str(name);
        report.push('\t');
        report.push_str(value);
        report.push('\n');
    }
    Ok(report)
}

fn recorded_hour_window_settings(
    window: RecordedHourWindow,
    counts: RecordedHourInputCounts,
) -> String {
    let warmup_start = window
        .warmup_start_ns
        .map_or_else(|| "NONE".to_owned(), |value| value.to_string());
    let warmup_end = window
        .warmup_start_ns
        .map_or_else(|| "NONE".to_owned(), |_| window.start_ns.to_string());
    format!(
        "replay_receipt_start_ns_exclusive\t{}\nreplay_receipt_end_ns_inclusive\t{}\ndisplay_receipt_start_ns_exclusive\t{}\ndisplay_receipt_end_ns_inclusive\t{}\ndisplay_ticks\t{}\ndisplay_admitted_events\t{}\nwarmup_enabled\t{}\nwarmup_receipt_start_ns_exclusive\t{}\nwarmup_receipt_end_ns_inclusive\t{}\nwarmup_ticks\t{}\nwarmup_admitted_events\t{}\n",
        window.replay_start_ns(),
        window.end_ns,
        window.start_ns,
        window.end_ns,
        window.frame_count(),
        counts.display_events,
        window.warmup_start_ns.is_some(),
        warmup_start,
        warmup_end,
        window.warmup_frame_count(),
        counts.warmup_events,
    )
}

fn recorded_hour_tracker_timing_settings(
    timing: crate::surveillance::TrackerTimingProfile,
) -> Result<String, String> {
    match timing {
        crate::surveillance::TrackerTimingProfile::ArchivedFixed10_30_120V1 => Ok(format!(
            "tracker_timing_profile\tARCHIVED_FIXED_10_30_120_V1\ntracker_expected_interval_ns\t{}\ntracker_init_interval_ns\t{}\ntracker_drop_after_ns\t{}\n",
            crate::surveillance::RECORDED_HOUR_EXPECTED_INTERVAL_NS,
            crate::surveillance::RECORDED_HOUR_INIT_INTERVAL_NS,
            crate::surveillance::RECORDED_HOUR_DROP_AFTER_NS,
        )),
        crate::surveillance::TrackerTimingProfile::DefaultV1 => {
            Err("recorded-hour tracker timing profile selection is inconsistent".into())
        }
    }
}

fn review_view_settings(
    view: Option<RegionalReviewView>,
    config: SurveillanceConfig,
    profile: RegionalRunProfile,
) -> String {
    let view_id = view.map_or("LEGACY_DEFAULT", RegionalReviewView::id);
    let map_detail = view.map_or("DEFAULT_ALL_LAYERS", RegionalReviewView::map_detail);
    let enabled_layers = oa_display::core::scene::LAYER_NAMES
        .iter()
        .zip(oa_display::core::scene::layers_flags(
            &profile.surveillance.map_layers,
        ))
        .filter_map(|(name, enabled)| enabled.then_some(*name))
        .collect::<Vec<_>>()
        .join(",");
    let non_ifr_airport_max_nm = if profile.surveillance.ifr_airports_only {
        0.0
    } else {
        oa_display::core::scene::DEFAULT_NON_IFR_AIRPORT_MAX_NM
    };
    let fix_max_nm = if profile.surveillance.fixes_to_view_range {
        config.range_nm
    } else {
        oa_display::core::scene::DEFAULT_FIX_MAX_NM
    };
    let runway_max_nm = if profile.surveillance.ifr_airports_only {
        0.0
    } else {
        oa_display::core::scene::DEFAULT_RUNWAY_MAX_NM
    };
    format!(
        "review_view\t{view_id}\nmap_detail\t{map_detail}\nmap_layers\t{enabled_layers}\nifr_airports_only\t{}\nnon_ifr_airport_max_nm\t{non_ifr_airport_max_nm}\nrunway_detail_max_nm\t{runway_max_nm}\nfix_max_nm\t{fix_max_nm}\ncentre_lat_e7\t{}\ncentre_lon_e7\t{}\nrange_nm\t{}\nframe_width\t{}\nframe_height\t{}\n",
        profile.surveillance.ifr_airports_only,
        config.centre_lat_e7,
        config.centre_lon_e7,
        config.range_nm,
        profile.surveillance.frame_width,
        profile.surveillance.frame_height,
    )
}

fn elapsed_ns(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Public fixed synthetic fixture, containing no operational adaptation/data. The two fixes
/// support an explicit normalized direct route for integration drills.
pub fn synthetic_model() -> Result<Model, String> {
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
        vertices: Vec::new(),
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
        let mut intern = |text: &str| -> Result<model::StrIx, String> {
            let raw = model
                .strings
                .offsets
                .len()
                .checked_sub(1)
                .ok_or("invalid string table")?;
            let index = model::StrIx::new(u32::try_from(raw).map_err(|_| "string index overflow")?);
            model.strings.text.push_str(text);
            model.strings.offsets.push(
                u32::try_from(model.strings.text.len()).map_err(|_| "string length overflow")?,
            );
            Ok(index)
        };
        let ident = intern(name)?;
        let region = intern("K1")?;
        model.points.kind.push(model::point_kind::FIX);
        model.points.lat.push(lat);
        model.points.lon.push(lon);
        model.points.elev_ft.push(model::ELEV_NONE);
        model.points.ident.push(ident);
        model.points.alt_ident.push(model::StrIx::NONE);
        model.points.region.push(region);
        model.points.scope.push(model::StrIx::NONE);
        model.points.name.push(model::StrIx::NONE);
        model::bit_push(&mut model.points.src_nasr, false);
        model::bit_push(&mut model.points.src_cifp, false);
        model::bit_push(&mut model.points.in_area, true);
        model::bit_push(&mut model.points.cls_b, false);
        model::bit_push(&mut model.points.cls_c, false);
        model::bit_push(&mut model.points.cls_d, false);
        model::bit_push(&mut model.points.cls_e, false);
    }
    Ok(model)
}

pub fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new evidence output after path refusal; write only, never reads an input
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    oa_sealed::Sealed::production()
        .verify_open(path, &file)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}

pub fn run_session(bytes: &[u8], output: &Path, source: &ModelSource) -> Result<(), String> {
    run_session_with_safety(bytes, output, source, &MsawSource::Disabled)
}

pub fn run_session_with_safety(
    bytes: &[u8],
    output: &Path,
    source: &ModelSource,
    safety: &MsawSource,
) -> Result<(), String> {
    run_session_with_options(bytes, output, source, safety, None)
}

pub fn run_session_with_options(
    bytes: &[u8],
    output: &Path,
    source: &ModelSource,
    safety: &MsawSource,
    performance: Option<&Path>,
) -> Result<(), String> {
    run_session_with_profile_options(
        bytes,
        output,
        source,
        safety,
        performance,
        RegionalCliProfile::Default,
    )
}

pub fn run_session_with_profile_options(
    bytes: &[u8],
    output: &Path,
    source: &ModelSource,
    safety: &MsawSource,
    performance: Option<&Path>,
    selected_profile: RegionalCliProfile,
) -> Result<(), String> {
    run_session_with_profile_options_and_quarantine_release(
        bytes,
        output,
        source,
        safety,
        performance,
        selected_profile,
        None,
    )
}

/// Run a bounded replay and optionally append before acknowledging one explicitly selected
/// pending queue front as a caller-claimed manual-responsibility handoff.
pub fn run_session_with_profile_options_and_quarantine_release(
    bytes: &[u8],
    output: &Path,
    source: &ModelSource,
    safety: &MsawSource,
    performance: Option<&Path>,
    selected_profile: RegionalCliProfile,
    quarantine_release: Option<&QuarantineReleaseOptions>,
) -> Result<(), String> {
    run_session_with_options_and_quarantine_release(
        bytes,
        output,
        source,
        safety,
        performance,
        RegionalSessionOptions {
            profile: selected_profile,
            recorded_hour: None,
            review_view: None,
            display: Default::default(),
            route_conform: None,
            crda: None,
            mci: None,
            code_bank: None,
            sua: None,
            wake: None,
            separation: None,
        },
        quarantine_release,
    )
}

struct SessionRequest<'a> {
    bytes: &'a [u8],
    /// `bytes` with each line that is not UTF-8 put aside (see
    /// [`crate::training::live_recording_bytes`]); the rows are read from this, the size and the
    /// digest are of `bytes`.
    lines: &'a [u8],
    output: &'a Path,
    source: &'a ModelSource,
    safety: &'a MsawSource,
    performance: Option<&'a Path>,
    options: RegionalSessionOptions,
    quarantine_release: Option<&'a QuarantineReleaseOptions>,
    /// The radar half of a version-2 recording, if it is one. The session reads
    /// [`RadarSide::core_text`], not `bytes`, so radar cannot change what it computes.
    radar: Option<&'a crate::radar_input::RadarSide>,
    /// Where to write the hash-chained input log (and `<path>.evidence`), if asked for.
    input_log: Option<&'a Path>,
    weather: Option<(&'a Path, crate::weather::WeatherSetup)>,
}

struct RuntimeConstruction {
    runtime: crate::runtime::RegionalRuntime,
    cfg: SurveillanceConfig,
    settings_centre: String,
    activation: Option<oa_adapt::local_inventory::LocalActivation>,
    startup_processor_report: Option<oa_adapt::local_inventory::LocalInventoryReport>,
}

struct SessionRuntimeSetup {
    runtime: crate::runtime::RegionalRuntime,
    cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
    settings_centre: String,
    activation: Option<oa_adapt::local_inventory::LocalActivation>,
    processor_report: String,
    snapshot_sha: [u8; 32],
    map_evidence: Option<String>,
    executable_sha: [u8; 32],
}

enum SessionBatchSource<'a> {
    Legacy(std::vec::IntoIter<ReceiptBatch>),
    RecordedHour(Box<RecordedHourTickStream<'a>>),
}

impl SessionBatchSource<'_> {
    fn next_batch(&mut self) -> Result<Option<ReceiptBatch>, String> {
        match self {
            Self::Legacy(batches) => Ok(batches.next()),
            Self::RecordedHour(stream) => stream.next_batch(),
        }
    }
}

/// Why a run whose input holds controller entries does not start without a chain.
const NO_ENTRY_AUDIT_OPTION: &str = "the input holds controller entries but no audit chain is configured; give --entry-audit FILE (a new file) so that each entry is recorded before it takes effect";

impl SessionBatchSource<'_> {
    /// Whether a batch holds a controller entry. The recorded-hour stream is not read ahead: with
    /// no chain the engine refuses an entry in it by name.
    fn holds_controller_entries(&self) -> bool {
        match self {
            Self::Legacy(batches) => batches.as_slice().iter().any(|batch| {
                batch
                    .events
                    .iter()
                    .any(|event| matches!(event.kind, crate::input::EventKind::Operator(_)))
            }),
            Self::RecordedHour(_) => false,
        }
    }

    fn first_actual_or_declared_receipt_ns(
        &self,
        runtime: &crate::runtime::RegionalRuntime,
        fallback_receipt_ns: i64,
    ) -> Result<i64, String> {
        match self {
            Self::Legacy(batches) => Ok(crate::runtime::first_actual_frame_receipt_ns(
                runtime,
                batches.as_slice(),
            )?
            .unwrap_or(fallback_receipt_ns)),
            Self::RecordedHour(_) => Ok(fallback_receipt_ns),
        }
    }
}

struct SessionAdmission<'a> {
    /// Rows that did not parse, with the count of batches closed before each; the run sets them
    /// aside instead of stopping.
    rejected_rows: Vec<(crate::runtime::RejectedRow, usize)>,
    rejected_unlisted: u64,
    batches: SessionBatchSource<'a>,
    frame_count: usize,
    admitted_event_total: u64,
    warmup_event_total: u64,
    first_receipt_ns: i64,
    radar: Option<&'a crate::radar_input::RadarSide>,
}

struct SessionAuxiliary {
    performance_data: Option<crate::performance::PerformanceInputs>,
    safety_data: Option<String>,
    safety_manifest_sha: Option<[u8; 32]>,
    /// The watched directory of weather files and the store beside the log, when there is one.
    weather: Option<(PathBuf, Option<PathBuf>)>,
}

struct SessionOutput {
    manifest: String,
    processor_report: String,
}

struct SessionFrameContext<'runtime, 'input, 'data> {
    runtime: &'runtime mut crate::runtime::RegionalRuntime,
    batches: SessionBatchSource<'input>,
    performance_data: Option<&'data crate::performance::PerformanceInputs>,
    output: &'runtime Path,
    options: RegionalSessionOptions,
    manifest: String,
    frame_count: usize,
    admitted_event_total: u64,
    hour_rows: Option<String>,
    hour_summary: RecordedHourSummary,
    processed_frames: usize,
    processed_warmup_frames: usize,
    /// Per-sensor radar counts and feed state, published each frame; `None` with no radar.
    radar: Option<crate::radar_input::RadarFrames<'input>>,
    /// The receipt of each radar's latest north marker, filled each frame from `radar`.
    radar_markers: Vec<Option<i64>>,
    /// The radar of the recording and the index of its next row, when the run fuses it.
    fusion_feed: Option<crate::radar_input::RadarFeed<'input>>,
    /// The watched directory of weather files (OA-WX-021), when the run draws weather.
    weather: Option<crate::weather::WeatherWatch>,
    /// The input log; every input below is written to it before it is applied.
    log: Option<&'runtime mut FileLog>,
}

fn validate_session_request(request: &SessionRequest<'_>) -> Result<(), String> {
    let selected_profile = request.options.profile;
    let input_limit = if selected_profile == RegionalCliProfile::RecordedHourRendered {
        crate::recordings_cli::MAX_RECORDED_HOUR_BYTES
    } else {
        16 * 1024 * 1024
    };
    if request.bytes.len() > input_limit {
        return Err("normalized input exceeds byte limit".into());
    }
    match (selected_profile, request.options.recorded_hour) {
        (RegionalCliProfile::RecordedHourRendered, Some(_))
        | (RegionalCliProfile::Default | RegionalCliProfile::RecordedPeakRendered, None) => {}
        _ => return Err("recorded-hour window/profile selection is inconsistent".into()),
    }
    if let Some(window) = request.options.recorded_hour {
        RecordedHourWindow::new_with_warmup(
            window.start_ns,
            window.end_ns,
            window.warmup_start_ns,
        )?;
        for second in 0..window.replay_frame_count() {
            let tick =
                window.replay_start_ns() + (second as i64 + 1) * crate::surveillance::SECOND_NS;
            if oa_sealed::in_sealed_window(tick) {
                return Err("recorded-hour window crosses a sealed source-time interval".into());
            }
        }
    }
    oa_sealed::refuse(request.output)?;
    Ok(())
}

fn session_profile_and_config(
    request: &SessionRequest<'_>,
) -> (SurveillanceConfig, RegionalRunProfile) {
    let cfg = SurveillanceConfig {
        centre_lat_e7: 410_000_000,
        centre_lon_e7: -870_000_000,
        range_nm: 180.0,
    };
    let mut profile = regional_cli_runtime_profile(request.options.profile);
    if let Some(view) = request.options.review_view {
        profile.surveillance.map_layers = view.map_layers();
        profile.surveillance.ifr_airports_only = view.ifr_airports_only();
        profile.surveillance.fixes_to_view_range = view.fixes_to_view_range();
    }
    if let Some((width, height)) = request.options.display.frame_size {
        profile.surveillance.frame_width = width;
        profile.surveillance.frame_height = height;
    }
    if request.options.review_view.is_some() {
        profile.surveillance.frame_width = crate::surveillance::REVIEW_FRAME_WIDTH;
        profile.surveillance.frame_height = crate::surveillance::REVIEW_FRAME_HEIGHT;
    }
    if let Some(window) = request.options.recorded_hour {
        profile.surveillance.max_frames = if window.warmup_start_ns.is_some() {
            RECORDED_HOUR_MAX_FRAMES
        } else {
            window.frame_count()
        };
    }
    (cfg, profile)
}

/// Writes the processor report of a package that is refused at startup, and gives the refusal. A
/// package with no issue record is named as such in both (OA-AUDIT-016).
fn refuse_startup(
    output: &Path,
    processor_id: u32,
    expected_manifest_sha256: [u8; 32],
    refused: &oa_adapt::manifest::VerifyError,
) -> Result<String, String> {
    let unissued = matches!(refused, oa_adapt::manifest::VerifyError::NotIssued);
    fs::create_dir(output).map_err(|error| format!("create startup refusal output: {error}"))?;
    let mut report = crate::processor_inventory::startup_refusal_report(
        processor_id,
        expected_manifest_sha256,
        crate::processor_inventory::observed_unix_time_ns(),
    );
    if unissued {
        report.push_str(crate::processor_inventory::NOT_ISSUED_LINE);
    }
    write_new(&output.join("processor-report.tsv"), report.as_bytes())?;
    Ok(if unissued {
        "the adaptation package has no issue record; no model activated".into()
    } else {
        "issued adaptation startup verification refused; no model activated".into()
    })
}

fn construct_session_runtime(
    request: &SessionRequest<'_>,
    mut cfg: SurveillanceConfig,
    profile: RegionalRunProfile,
) -> Result<RuntimeConstruction, String> {
    let audit_checkpoint = request
        .quarantine_release
        .map_or_else(oa_audit_core::genesis, |release| release.audit_checkpoint);
    let mut activation = None;
    let mut startup_processor_report = None;
    let mut settings_centre = "ZAU1".to_owned();
    let runtime = match request.source {
        ModelSource::Snapshot(path) => {
            let model_bytes = read_guarded(path, MAX_SNAPSHOT_BYTES)?;
            let model = oa_airspace::core::snapshot::decode(&model_bytes)
                .map_err(|e| format!("snapshot: {e:?}"))?;
            let centre = if request.options.profile == RegionalCliProfile::RecordedHourRendered {
                settings_centre = model.meta.artcc.clone();
                recorded_hour_centre(&settings_centre)?
            } else {
                *b"ZAU1"
            };
            if let Some(view) = request.options.review_view {
                cfg = resolve_regional_review_view(&model, view)?;
            }
            let snapshot_sha = oa_sha256::sha256(&model_bytes);
            let mut runtime = regional_new_with_profile_and_quarantine_audit_checkpoint(
                model,
                snapshot_sha,
                centre,
                cfg,
                profile,
                audit_checkpoint,
            )?;
            // The navaid variations of a route-reference snapshot sit beside it (OA-FLT-073); a
            // snapshot with none reads a radial-distance fix as a refusal.
            let mut beside = path.as_os_str().to_owned();
            beside.push(".variations");
            let beside = std::path::PathBuf::from(beside);
            if beside.is_file() {
                // seal-allow: the route reference's own sidecar, bound to the snapshot by its SHA-256
                let text = std::fs::read_to_string(&beside)
                    .map_err(|e| format!("variations {}: {e}", beside.display()))?;
                runtime.set_nas_route_variations(
                    oa_airspace::shell::nas_route::variations_from_text(&snapshot_sha, &text)
                        .map_err(|e| format!("{}: {e}", beside.display()))?,
                );
            }
            runtime
        }
        ModelSource::Synthetic => {
            let model_bytes = oa_airspace::core::snapshot::encode(&synthetic_model()?)
                .map_err(|e| format!("synthetic snapshot: {e:?}"))?;
            let model = oa_airspace::core::snapshot::decode(&model_bytes)
                .map_err(|e| format!("synthetic snapshot: {e:?}"))?;
            if let Some(view) = request.options.review_view {
                cfg = resolve_regional_review_view(&model, view)?;
            }
            let snapshot_sha = oa_sha256::sha256(&model_bytes);
            regional_new_with_profile_and_quarantine_audit_checkpoint(
                model,
                snapshot_sha,
                *b"ZAU1",
                cfg,
                profile,
                audit_checkpoint,
            )?
        }
        ModelSource::IssuedPackage {
            root,
            expected_manifest_sha256,
            processor_id,
        } => {
            let (package, local_activation) = match oa_adapt::local_inventory::verify_local_startup(
                root,
                *expected_manifest_sha256,
                *processor_id,
            ) {
                Ok(verified) => verified,
                Err(refused) => {
                    return Err(refuse_startup(
                        request.output,
                        *processor_id,
                        *expected_manifest_sha256,
                        &refused,
                    )?);
                }
            };
            if let Some(view) = request.options.review_view {
                cfg = resolve_regional_review_view(package.model(), view)?;
            }
            let centre = if request.options.profile == RegionalCliProfile::RecordedHourRendered {
                let facility = package.identity().facility.clone();
                settings_centre = facility.clone();
                recorded_hour_centre(&facility)?
            } else {
                *b"ZAU1"
            };
            let runtime = regional_new_from_issued_package_with_audit_checkpoint(
                package,
                centre,
                cfg,
                profile,
                audit_checkpoint,
            )?;
            let report = crate::processor_inventory::check_active_runtime_adaptation(
                &runtime,
                &local_activation,
                crate::processor_inventory::observed_unix_time_ns(),
            )
            .map_err(str::to_owned)?;
            if report.status != oa_adapt::local_inventory::LocalInventoryStatus::Match {
                return Err(format!(
                    "issued adaptation startup disk recheck refused: {:?}\n{}",
                    report.status,
                    oa_adapt::local_inventory::render_processor_report_tsv("STARTUP", &report)
                ));
            }
            activation = Some(local_activation);
            startup_processor_report = Some(report);
            runtime
        }
    };
    // The ghosts are enabled here, for a live run and for a replay alike; the log's first record
    // then checks the digest of the file (OA-DSP-130).
    let mut runtime = runtime;
    if let Some(config) = &request.options.crda {
        crate::runtime::regional_enable_crda(&mut runtime, config)?;
    }
    if let Some(config) = &request.options.mci {
        crate::runtime::regional_enable_mci(&mut runtime, config)?;
    }
    if let Some(config) = &request.options.code_bank {
        crate::runtime::regional_enable_code_bank(&mut runtime, config)?;
    }
    if let Some(config) = &request.options.sua {
        crate::runtime::regional_enable_sua(&mut runtime, config)?;
    }
    if let Some(config) = &request.options.wake {
        crate::runtime::regional_enable_wake(&mut runtime, config)?;
    }
    Ok(RuntimeConstruction {
        runtime,
        cfg,
        settings_centre,
        activation,
        startup_processor_report,
    })
}

fn prepare_session_runtime(request: &SessionRequest<'_>) -> Result<SessionRuntimeSetup, String> {
    let (cfg, profile) = session_profile_and_config(request);
    let built = construct_session_runtime(request, cfg, profile)?;
    let snapshot_sha = regional_adaptation_sha256(&built.runtime);
    let map_evidence = if request.options.recorded_hour.is_some() {
        let evidence = crate::runtime::regional_map_evidence(&built.runtime)?;
        if evidence.len() > 256 * 1024 {
            return Err("recorded-hour map evidence exceeds its fixed bound".into());
        }
        Some(evidence)
    } else {
        None
    };
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let executable_sha = hash_guarded(&executable, MAX_EXECUTABLE_BYTES)?;
    Ok(SessionRuntimeSetup {
        runtime: built.runtime,
        cfg: built.cfg,
        profile,
        settings_centre: built.settings_centre,
        activation: built.activation,
        processor_report: match built.startup_processor_report {
            Some(report) => {
                oa_adapt::local_inventory::render_processor_report_tsv("STARTUP", &report)
            }
            None => crate::processor_inventory::unpinned_source_report(),
        },
        snapshot_sha,
        map_evidence,
        executable_sha,
    })
}

fn admit_session_input<'a>(
    request: &SessionRequest<'a>,
    profile: RegionalRunProfile,
    budget: CutoffBudget,
) -> Result<SessionAdmission<'a>, String> {
    let text = match request.radar {
        Some(side) => side.core_text(),
        None => std::str::from_utf8(request.lines).map_err(|_| "input not UTF-8")?,
    };
    if text.lines().next() != Some("OA-RS\t1") {
        return Err("expected OA-RS header".into());
    }
    let mut rejected_rows = Vec::new();
    let mut rejected_unlisted = 0_u64;
    let (batches, frame_count, admitted_event_total, warmup_event_total, first_receipt_ns) =
        if let Some(window) = request.options.recorded_hour {
            let mut aside = crate::operator::SetAsideRows::default();
            let counts = validate_recorded_hour_input(
                text,
                window,
                profile.max_total_events,
                budget,
                &mut aside,
            )?;
            rejected_rows = aside.rows;
            rejected_unlisted = aside.unlisted;
            let batches =
                RecordedHourTickStream::new(text, window, profile.max_total_events, budget)?;
            (
                SessionBatchSource::RecordedHour(Box::new(batches)),
                window.frame_count(),
                counts.display_events,
                counts.warmup_events,
                window.replay_start_ns() + crate::surveillance::SECOND_NS,
            )
        } else {
            let mut cursor = session_cursor_new_with_budget(profile.max_total_events, budget)
                .map_err(|error| format!("session profile event capacity: {error:?}"))?;
            let mut batches = Vec::new();
            let mut row_text = crate::input::RouteTexts::new();
            for (index, row) in text.lines().enumerate().skip(1) {
                if row.is_empty() {
                    continue;
                }
                // A row whose content is invalid is set aside, line and kind only. The header,
                // the encoding, and the order and sequence of the rows that do parse are the
                // log's own structure: a break in those below still stops the run.
                row_text.clear();
                let event = match parse_event_line_into(row, &mut row_text) {
                    Ok(event) => event,
                    // A sealed-window time or a source time after receipt breaks the log's own
                    // time guards, like an ordering break: the run stops.
                    Err(
                        kind @ (crate::input::InputError::SealedTimestamp
                        | crate::input::InputError::SourceAfterReceipt),
                    ) => return Err(format!("input: {kind:?}")),
                    Err(kind) => {
                        if rejected_rows.len() < crate::runtime::MAX_REJECTED_ROWS {
                            let line = u64::try_from(index + 1).unwrap_or(u64::MAX);
                            rejected_rows
                                .push((crate::runtime::RejectedRow { line, kind }, batches.len()));
                        } else {
                            rejected_unlisted += 1;
                        }
                        continue;
                    }
                };
                match push_event_with_text(&mut cursor, event, &row_text) {
                    Ok(Some(batch)) => batches.push(batch),
                    Ok(None) => {}
                    // Over its source's share of the total: dropped and counted with the rows
                    // refused but not listed (OA-TRK-451).
                    Err(SessionError::SourceShareFull) => rejected_unlisted += 1,
                    Err(error) => return Err(format!("input order: {error:?}")),
                }
            }
            if let Some(batch) = flush_receipt_group(&mut cursor)
                .map_err(|error| format!("input order: {error:?}"))?
            {
                batches.push(batch);
            }
            if batches.is_empty() {
                return Err("session contains no events".into());
            }
            let first_receipt_ns = batches.first().ok_or("session has no cutoff")?.receipt_ns;
            let frame_count = batches.len();
            let admitted_event_total = session_total_events(&cursor);
            (
                SessionBatchSource::Legacy(batches.into_iter()),
                frame_count,
                admitted_event_total,
                0,
                first_receipt_ns,
            )
        };
    // Radar rows that did not parse come first: they are set aside before any frame, and the
    // runtime keeps its own 128 and counts the rest.
    if let Some(side) = request.radar {
        for (row, _) in &mut rejected_rows {
            row.line = side.file_line(row.line);
        }
        let aside = side.set_aside();
        rejected_rows.splice(0..0, aside.rows.iter().copied());
        rejected_unlisted = rejected_unlisted.saturating_add(aside.unlisted);
    }
    Ok(SessionAdmission {
        rejected_rows,
        rejected_unlisted,
        batches,
        frame_count,
        admitted_event_total,
        warmup_event_total,
        first_receipt_ns,
        radar: request.radar,
    })
}

/// Names the rules of the run in its log, then sets the 3 NM settings before the first cutoff,
/// through the log when there is one: the host's,
/// or the default under a minimum below 5 NM, so that every log written under such a minimum
/// states them and a replay can tell a log from before the rule (OA-CA-070).
pub(crate) fn set_session_separation(
    runtime: &mut crate::runtime::RegionalRuntime,
    mut log: Option<&mut FileLog>,
    given: Option<crate::separation_mode::SeparationSettings>,
) -> Result<(), String> {
    if let Some(log) = log.as_deref_mut() {
        crate::session_rules::name_in_log(runtime, log)?;
    }
    let Some(settings) = given
        .or_else(|| crate::runtime::regional_separation_unstated(runtime).then(Default::default))
    else {
        return Ok(());
    };
    match log {
        Some(log) => {
            log.apply_strict(runtime, &LogInput::SeparationSettings(settings))?;
        }
        None => crate::runtime::regional_set_separation(runtime, settings),
    }
    Ok(())
}

fn load_session_auxiliary(
    request: &SessionRequest<'_>,
    runtime: &mut crate::runtime::RegionalRuntime,
    first_render_receipt_ns: i64,
    mut log: Option<&mut FileLog>,
) -> Result<SessionAuxiliary, String> {
    // The digest of the CRDA config is the log's first record, so a replay given another file is
    // refused by name before anything else is read.
    if let (Some(config), Some(log)) = (&request.options.crda, log.as_deref_mut()) {
        log.apply_strict(
            runtime,
            &LogInput::CrdaConfig {
                sha256: config.sha256(),
            },
        )?;
    }
    // The code bank's digest follows, still before any flight is seen (OA-FLT-065).
    if let (Some(config), Some(log)) = (&request.options.code_bank, log.as_deref_mut()) {
        log.apply_strict(
            runtime,
            &LogInput::CodeBank {
                sha256: config.sha256(),
            },
        )?;
    }
    // The radar fusion is attached here, after the first-frame preview that clones the runtime,
    // and its table digest is logged next (OA-REG-098). Without the option nothing is changed.
    if let Some(side) = request.radar {
        if let Some(options) = side.fusion() {
            crate::runtime::regional_attach_radar(
                runtime,
                side.sites(),
                side.sites_sha256(),
                options,
            )?;
            if let Some(log) = log.as_deref_mut() {
                log.apply_strict(
                    runtime,
                    &LogInput::RadarSetup {
                        sha256: side.sites_sha256(),
                        registration: options.registration,
                    },
                )?;
            }
        }
    }
    // The wake config's digest follows (OA-DSP-155), so a replay given another file is refused.
    if let (Some(config), Some(log)) = (&request.options.wake, log.as_deref_mut()) {
        log.apply_strict(
            runtime,
            &LogInput::WakeConfig {
                sha256: config.sha256(),
                table_sha256: crate::wake_session::table_sha256(),
            },
        )?;
    }
    // The area file's digest follows (OA-DSP-136), so a replay given another file is refused.
    if let (Some(config), Some(log)) = (&request.options.sua, log.as_deref_mut()) {
        log.apply_strict(
            runtime,
            &LogInput::SuaFile {
                sha256: config.sha256(),
            },
        )?;
    }
    // Weather (OA-WX-021): the settings are the log's, so a replay needs no directory.
    if let Some((_, setup)) = request.weather {
        match log.as_deref_mut() {
            Some(log) => {
                log.apply_strict(runtime, &LogInput::WeatherSetup(setup))?;
            }
            None => crate::runtime::regional_enable_weather(runtime, setup)?,
        }
    }
    // The viewing position is set before the first cutoff, through the log when there is one.
    if let Some(position) = request.options.display.position {
        match log.as_deref_mut() {
            Some(log) => {
                log.apply_strict(
                    runtime,
                    &LogInput::SetPosition {
                        pitch_um: position.pitch_um,
                        distance_mm: position.distance_mm,
                        brightness_pct: position.brightness_pct,
                    },
                )?;
            }
            None => crate::runtime::regional_set_position(runtime, &position)?,
        }
    }
    set_session_separation(runtime, log.as_deref_mut(), request.options.separation)?;
    let performance_data = request
        .performance
        .map(crate::performance::load_performance)
        .transpose()?;
    let mut safety_data = None;
    let safety_manifest_sha = match request.safety {
        MsawSource::Disabled => None,
        MsawSource::Synthetic => {
            if !matches!(request.source, ModelSource::Synthetic) {
                return Err(
                    "synthetic MSAW requires the explicit synthetic adaptation model".into(),
                );
            }
            match log.as_deref_mut() {
                Some(log) => {
                    log.apply_strict(runtime, &LogInput::EnableSyntheticMsaw)?;
                }
                None => crate::runtime::regional_enable_synthetic_msaw(runtime)?,
            }
            None
        }
        MsawSource::Manifest(path) => {
            let (data, manifest_sha) =
                crate::msaw_bridge::load_msaw_manifest(path, first_render_receipt_ns / 1_000_000)?;
            let evidence = format!(
                "OA_REGIONAL_MSAW_DATA\t1\nprovenance\n{:#?}\nsettings\n{:#?}\nlimits\n{:#?}\n",
                data.provenance,
                data.settings,
                crate::msaw_provider::regional::RegionalDataLimits::default()
            );
            if evidence.len() > 2 * 1024 * 1024 {
                return Err("MSAW startup evidence exceeds 2 MiB".into());
            }
            safety_data = Some(evidence);
            match log.as_deref_mut() {
                Some(log) => {
                    let cutoff_ms = first_render_receipt_ns / 1_000_000;
                    let side = log.side_mut();
                    side.msaw_manifest = Some(path.clone());
                    side.msaw_loaded = Some((data, manifest_sha));
                    log.apply_strict(runtime, &LogInput::EnableMsaw { cutoff_ms })?;
                }
                None => crate::runtime::regional_enable_msaw(runtime, data)?,
            }
            Some(manifest_sha)
        }
    };
    if let Some(setup) = request.options.route_conform {
        match log {
            Some(log) => {
                log.apply_strict(runtime, &LogInput::EnableRouteConform(setup))?;
            }
            None => crate::runtime::regional_enable_route_conform(runtime, setup)?,
        }
    }
    Ok(SessionAuxiliary {
        performance_data,
        safety_data,
        safety_manifest_sha,
        weather: request.weather.map(|(dir, _)| {
            let store = request.input_log.map(crate::weather::store_of);
            (dir.to_path_buf(), store)
        }),
    })
}

fn initialize_session_output(
    request: &SessionRequest<'_>,
    setup: &SessionRuntimeSetup,
    admission: &SessionAdmission<'_>,
    auxiliary: &SessionAuxiliary,
    budget: CutoffBudget,
) -> Result<SessionOutput, String> {
    fs::create_dir(request.output).map_err(|error| format!("create new output: {error}"))?;
    let settings = build_session_settings(request, setup, admission, auxiliary, budget)?;
    write_new(&request.output.join("settings.tsv"), settings.as_bytes())?;
    write_session_input_evidence(request, setup, auxiliary, settings)
}

/// The conflict-alert lines of the run settings: the values conflict alert actually ran with, and
/// where they came from (the issued facility preset, with the digest of its bytes, or the
/// development settings).
fn ca_settings_text(ca: &crate::surveillance::CaRunSettings) -> String {
    let mut text = format!(
        "CA_h_m\t{}\nCA_v_ft\t{}\nCA_lookahead_ns\t{}\n",
        ca.default_h_m, ca.default_v_ft, ca.look_ahead_ns
    );
    match ca.source {
        crate::surveillance::CaSource::Preset => text.push_str("CA_source\tpreset\n"),
        crate::surveillance::CaSource::Development => text.push_str("CA_source\tdevelopment\n"),
    }
    if let Some(sha) = ca.preset_sha256 {
        text.push_str(&format!("CA_preset_sha256\t{}\n", oa_sha256::to_hex(&sha)));
    }
    text
}

/// The settings lines of the options that are configs the run may or may not be given.
fn optional_config_settings(options: &RegionalSessionOptions) -> String {
    let mut text = String::new();
    if let Some(config) = &options.crda {
        text.push_str(&crate::crda_session::CrdaSession::settings_text(config));
    }
    if let Some(config) = &options.mci {
        text.push_str(&crate::mci_session::MciSession::settings_text(config));
    }
    if let Some(config) = &options.wake {
        text.push_str(&crate::wake_session::WakeSession::settings_text(config));
    }
    text
}

/// What the settings say the radar of a recording is used for.
fn radar_use_word(side: &crate::radar_input::RadarSide) -> &'static str {
    match side.fusion() {
        None => "COUNTED_NOT_TRACKED",
        Some(options) if options.registration => "FUSED_REGISTRATION_ON",
        Some(_) => "FUSED_REGISTRATION_OFF",
    }
}

fn build_session_settings(
    request: &SessionRequest<'_>,
    setup: &SessionRuntimeSetup,
    admission: &SessionAdmission<'_>,
    auxiliary: &SessionAuxiliary,
    budget: CutoffBudget,
) -> Result<String, String> {
    let (source, safety, options) = (request.source, request.safety, request.options);
    let profile = setup.profile;
    let cfg = setup.cfg;
    let settings_centre = &setup.settings_centre;
    let admitted_event_total = admission.admitted_event_total;
    let warmup_event_total = admission.warmup_event_total;
    let safety_manifest_sha = auxiliary.safety_manifest_sha;
    let map_evidence = setup.map_evidence.as_deref();
    let performance_data = auxiliary.performance_data.as_ref();
    let ca_text = ca_settings_text(&crate::runtime::regional_ca_run_settings(&setup.runtime));
    let final_text = crate::runtime::regional_final_monitor_settings_text(&setup.runtime);
    let mut settings = match options.profile {
        // Keep the historical default configuration; append the selected view metadata below.
        RegionalCliProfile::Default => format!(
            "OA_REGIONAL_SETTINGS\t1\ncentre\tZAU1\nconfiguration\t{cfg:?}\ntracks\t{}\nframes\t512\nmax_events_per_receipt\t{}\nframe_gap_max_ns\t60000000000\n{ca_text}{final_text}trajectory_track_age_max_ms\t5000\nnormalization\tpositive-address airborne positions\nmodel\t{}\n",
            profile.surveillance.max_tracks,
            budget.limit(),
            source.evidence_label()
        ),
        RegionalCliProfile::RecordedPeakRendered => format!(
            "OA_REGIONAL_SETTINGS\t1\ncentre\tZAU1\nprofile\t{}\nconfiguration\t{cfg:?}\ntracks\t{}\nflights\t{}\nframes\t512\nsurveillance_max_frames\t{}\nmax_total_events\t{}\nmax_events_per_receipt\t{}\nmax_drain_rows\t{}\nmax_baro_evidence\t{}\nmax_open_alerts\t{}\nmax_candidate_pairs\t{}\nmax_ca_work_per_frame\t{}\nmax_flight_log_entries\t{}\nmax_presentation_updates\t{}\nrender_scope\t{}\nframe_gap_max_ns\t60000000000\n{ca_text}{final_text}trajectory_track_age_max_ms\t5000\nnormalization\tpositive-address airborne positions\nmodel\t{}\n",
            regional_cli_profile_id(options.profile),
            profile.surveillance.max_tracks,
            profile.max_flights,
            profile.surveillance.max_frames,
            profile.max_total_events,
            budget.limit(),
            profile.surveillance.max_drain_rows,
            profile.surveillance.max_baro_evidence,
            profile.surveillance.max_open_alerts,
            profile.surveillance.max_candidate_pairs,
            profile.surveillance.max_ca_work_per_frame,
            profile.max_flight_log_entries,
            profile.surveillance.max_presentation_updates,
            profile.surveillance.render_scope,
            source.evidence_label()
        ),
        RegionalCliProfile::RecordedHourRendered => format!(
            "OA_REGIONAL_SETTINGS\t1\ncentre\t{}\nprofile\t{}\nconfiguration\t{cfg:?}\ntracks\t{}\nflights\t{}\nframes\t{}\nframe_cadence_ns\t{}\nsource_window_clock_basis\tOA-RS-v1-unqualified-source-ns\nsource_window_start_ns_inclusive\t{}\nsource_window_end_ns_exclusive\t{}\nrender_cutoff_clock_basis\tOA-RS-v1-ceiling-receipt-cutoff-ns\nrender_cutoff_start_ns_exclusive\t{}\nrender_cutoff_end_ns_inclusive\t{}\nsurveillance_max_frames\t{}\nmax_total_events\t{}\nmax_events_per_receipt\t{}\nmax_drain_rows\t{}\nmax_baro_evidence\t{}\nmax_open_alerts\t{}\nmax_candidate_pairs\t{}\nmax_ca_work_per_frame\t{}\nmax_flight_log_entries\t{}\nmax_presentation_updates\t{}\nrender_scope\t{}\nframe_gap_max_ns\t60000000000\n{ca_text}{final_text}trajectory_track_age_max_ms\t5000\nnormalization\tpositive-address airborne positions\nmodel\t{}\n",
            settings_centre,
            regional_cli_profile_id(options.profile),
            profile.surveillance.max_tracks,
            profile.max_flights,
            options
                .recorded_hour
                .ok_or("recorded-hour settings lack a window")?
                .frame_count(),
            crate::surveillance::SECOND_NS,
            options
                .recorded_hour
                .ok_or("recorded-hour settings lack a window")?
                .start_ns,
            options
                .recorded_hour
                .ok_or("recorded-hour settings lack a window")?
                .end_ns,
            options
                .recorded_hour
                .ok_or("recorded-hour settings lack a window")?
                .start_ns,
            options
                .recorded_hour
                .ok_or("recorded-hour settings lack a window")?
                .end_ns,
            profile.surveillance.max_frames,
            profile.max_total_events,
            budget.limit(),
            profile.surveillance.max_drain_rows,
            profile.surveillance.max_baro_evidence,
            profile.surveillance.max_open_alerts,
            profile.surveillance.max_candidate_pairs,
            profile.surveillance.max_ca_work_per_frame,
            profile.max_flight_log_entries,
            profile.surveillance.max_presentation_updates,
            profile.surveillance.render_scope,
            source.evidence_label()
        ),
    };
    if let Some(window) = options.recorded_hour {
        settings.push_str(&recorded_hour_window_settings(
            window,
            RecordedHourInputCounts {
                warmup_events: warmup_event_total,
                display_events: admitted_event_total,
            },
        ));
        settings.push_str(&recorded_hour_tracker_timing_settings(
            profile.surveillance.tracker_timing,
        )?);
    }
    settings.push_str("traffic_block_policy\tzau-correlated-blocks-v1\n");
    settings.push_str(&review_view_settings(options.review_view, cfg, profile));
    if let Some((width, height)) = options.display.frame_size {
        settings.push_str(&format!("frame_size\t{width}x{height}\n"));
    }
    if let Some(p) = options.display.position {
        settings.push_str(&format!(
            "position_profile\tpitch_um={} distance_mm={} brightness_pct={}\n",
            p.pitch_um,
            p.distance_mm,
            p.brightness_pct
                .map_or_else(|| "none".to_owned(), |b| b.to_string())
        ));
    }
    settings.push_str(&crate::separation_mode::settings_row(options.separation));
    if let Some(setup) = options.route_conform {
        settings.push_str(&format!(
            "route_conform\tlimit_mm={} raise_after={} clear_after={} gap_s={} work_cap={}\n",
            setup.limit_mm, setup.raise_after, setup.clear_after, setup.gap_s, setup.work_cap
        ));
    }
    settings.push_str(&optional_config_settings(&options));
    if let Some(config) = &options.code_bank {
        settings.push_str(&crate::code_bank_session::settings_text(config));
    }
    settings.push_str(&crate::sua::settings_text(options.sua.as_ref()));
    settings.push_str(match safety {
        MsawSource::Disabled => "msaw\tUNAVAILABLE_NOT_CONFIGURED\n",
        MsawSource::Synthetic => "msaw\tPUBLIC_SYNTHETIC_FLOOR_WEATHER\n",
        MsawSource::Manifest(_) => "msaw\tSUPPLIED_DATA_MANIFEST\n",
    });
    if let Some(sha) = safety_manifest_sha {
        settings.push_str(&format!(
            "msaw_input_manifest_sha256\t{}\n",
            oa_sha256::to_hex(&sha)
        ));
    }
    if let Some(side) = request.radar {
        settings.push_str(&format!(
            "radar_sites_sha256\t{}\nradar_rows\t{}\nradar_use\t{}\n",
            oa_sha256::to_hex(&side.sites_sha256()),
            side.row_count(),
            radar_use_word(side)
        ));
    }
    if let Some(data) = performance_data {
        settings.push_str(&format!(
            "vertical_profile\tEXPLICIT_PERFORMANCE\nperformance_sha256\t{}\n",
            oa_sha256::to_hex(&data.sha256)
        ));
    } else {
        settings.push_str("vertical_profile\tDISABLED\n");
    }
    if let Some(evidence) = map_evidence {
        settings.push_str(&format!(
            "map_evidence_sha256\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(evidence.as_bytes()))
        ));
    }
    Ok(settings)
}

fn write_session_input_evidence(
    request: &SessionRequest<'_>,
    setup: &SessionRuntimeSetup,
    auxiliary: &SessionAuxiliary,
    settings: String,
) -> Result<SessionOutput, String> {
    let bytes = request.bytes;
    let output = request.output;
    let options = request.options;
    let snapshot_sha = setup.snapshot_sha;
    let executable_sha = setup.executable_sha;
    let safety_data = auxiliary.safety_data.as_deref();
    let performance_data = auxiliary.performance_data.as_ref();
    let map_evidence = setup.map_evidence.as_deref();
    let manifest_header = if options.recorded_hour.is_some() {
        "OA_REGIONAL_HOUR_MANIFEST\t1"
    } else {
        "OA_REGIONAL_MANIFEST\t1"
    };
    let mut manifest = format!(
        "{manifest_header}\ninput_sha256\t{}\nsnapshot_sha256\t{}\nexecutable_sha256\t{}\nsettings_sha256\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(bytes)),
        oa_sha256::to_hex(&snapshot_sha),
        oa_sha256::to_hex(&executable_sha),
        oa_sha256::to_hex(&oa_sha256::sha256(settings.as_bytes()))
    );
    if let Some(data) = safety_data {
        write_new(&output.join("msaw-data.txt"), data.as_bytes())?;
        manifest.push_str(&format!(
            "msaw_data_sha256\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(data.as_bytes()))
        ));
    }
    if let Some(data) = performance_data {
        write_new(&output.join("performance-inputs.tsv"), &data.bytes)?;
        manifest.push_str(&format!(
            "performance_sha256\t{}\n",
            oa_sha256::to_hex(&data.sha256)
        ));
    }
    if let Some(evidence) = map_evidence {
        write_new(&output.join("map-evidence.tsv"), evidence.as_bytes())?;
        manifest.push_str(&format!(
            "map_evidence\tmap-evidence.tsv\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(evidence.as_bytes()))
        ));
    }
    Ok(SessionOutput {
        manifest,
        processor_report: setup.processor_report.clone(),
    })
}

fn render_session_frames<'runtime, 'input, 'data>(
    setup: &'runtime mut SessionRuntimeSetup,
    admission: SessionAdmission<'input>,
    auxiliary: &'data SessionAuxiliary,
    output: &'runtime Path,
    options: RegionalSessionOptions,
    session_output: SessionOutput,
    log: Option<&'runtime mut FileLog>,
) -> Result<SessionOutput, String> {
    let SessionOutput {
        manifest,
        processor_report,
    } = session_output;
    let radar_capacity = crate::runtime::regional_radar_capacity(&setup.runtime);
    let mut context = SessionFrameContext {
        runtime: &mut setup.runtime,
        batches: admission.batches,
        performance_data: auxiliary.performance_data.as_ref(),
        output,
        options,
        manifest,
        frame_count: admission.frame_count,
        admitted_event_total: admission.admitted_event_total,
        hour_rows: options.recorded_hour.map(|_| {
            format!(
                "OA_REGIONAL_FRAME_INDEX\t1\n{}",
                recorded_hour_frame_columns()
            )
        }),
        hour_summary: RecordedHourSummary::default(),
        processed_frames: 0,
        processed_warmup_frames: 0,
        radar: admission
            .radar
            .map(|side| crate::radar_input::RadarFrames::with_capacity(side, radar_capacity)),
        radar_markers: Vec::new(),
        fusion_feed: admission
            .radar
            .filter(|side| side.fusion().is_some())
            .map(crate::radar_input::RadarFeed::new),
        // A recorded session is driven as fast as it goes and waits for the reading thread.
        weather: auxiliary
            .weather
            .clone()
            .map(|(dir, store)| crate::weather::WeatherWatch::new(dir, store, true)),
        log,
    };
    if options.recorded_hour.is_some() {
        crate::runtime::regional_enable_ca_onsets(context.runtime)?;
    }
    refuse_unlisted(&mut context, admission.rejected_unlisted)?;
    let mut rejected = admission.rejected_rows.into_iter().peekable();
    let mut closed = 0_usize;
    loop {
        let batch = context.batches.next_batch()?;
        let Some(batch) = batch else { break };
        while let Some((row, _)) = rejected.next_if(|(_, before)| *before <= closed) {
            refuse_row(&mut context, &row)?;
        }
        closed += 1;
        render_session_batch(&mut context, batch)?;
    }
    // Rows after the last batch closed belong to no later frame; count them for the report.
    for (row, _) in rejected {
        refuse_row(&mut context, &row)?;
    }
    write_recorded_hour_outputs(&mut context)?;
    if let Some(radar) = context.radar.take() {
        let table = radar.finish();
        write_new(&output.join("radar-frames.tsv"), table.as_bytes())?;
        context.manifest.push_str(&format!(
            "radar_frames\tradar-frames.tsv\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(table.as_bytes()))
        ));
    }
    Ok(SessionOutput {
        manifest: context.manifest,
        processor_report,
    })
}

/// Rebuilds a session from the input log at `log` alone and returns one evidence line per record,
/// the same lines a live run writes beside its log. With `check`, the lines must equal that
/// live evidence file; the error names the first differing record.
pub fn replay_input_log(
    log: &Path,
    source: &ModelSource,
    safety: &MsawSource,
    options: RegionalSessionOptions,
    check: Option<&Path>,
) -> Result<String, String> {
    let request = SessionRequest {
        bytes: b"",
        lines: b"",
        output: log,
        source,
        safety,
        performance: None,
        options,
        quarantine_release: None,
        radar: None,
        input_log: None,
        weather: None,
    };
    let runtime = replay_runtime_for(&request)?;
    replay_given_log(runtime, log, safety, check)
}

/// The runtime a replay of a log written with these options starts from: the one a live run
/// starts from, before its first input. A node of the network builds each of its engines this way
/// (docs/NODE_NETWORK.md section 2), so every node starts from the same state.
pub fn replay_runtime(
    source: &ModelSource,
    safety: &MsawSource,
    options: RegionalSessionOptions,
) -> Result<crate::runtime::RegionalRuntime, String> {
    replay_runtime_for(&SessionRequest {
        bytes: b"",
        lines: b"",
        output: Path::new(""),
        source,
        safety,
        performance: None,
        options,
        quarantine_release: None,
        radar: None,
        input_log: None,
        weather: None,
    })
}

fn replay_runtime_for(
    request: &SessionRequest<'_>,
) -> Result<crate::runtime::RegionalRuntime, String> {
    let (cfg, profile) = session_profile_and_config(request);
    Ok(construct_session_runtime(request, cfg, profile)?.runtime)
}

/// Replays the log at `log` into `runtime`, which the caller built the way the live run did.
pub(crate) fn replay_runtime_log(
    mut runtime: crate::runtime::RegionalRuntime,
    log: &Path,
    safety: &MsawSource,
    check: Option<&Path>,
) -> Result<String, String> {
    replay_into(&mut runtime, log, safety, check).map(|(text, _)| text)
}

/// As [`replay_runtime_log`], for a person who was given a log and may have it without the files its
/// session wrote beside it: the report names those that were looked for and not found.
pub(crate) fn replay_given_log(
    mut runtime: crate::runtime::RegionalRuntime,
    log: &Path,
    safety: &MsawSource,
    check: Option<&Path>,
) -> Result<String, String> {
    let (text, stopped) = replay_into(&mut runtime, log, safety, check)?;
    let missing = (!stopped).then(|| not_found_line(&runtime, log)).flatten();
    Ok(match missing {
        Some(line) => format!("{text}\n{line}"),
        None => text,
    })
}

/// What the replay did not find beside `log`, as a line of the report.
fn not_found_line(runtime: &crate::runtime::RegionalRuntime, log: &Path) -> Option<String> {
    let console = crate::runtime::regional_entry_checkpoint(runtime).is_some();
    crate::log_stop::not_found(log, console)
}

/// The report of the replay, and whether it is that of a log that stopped.
fn replay_into(
    runtime: &mut crate::runtime::RegionalRuntime,
    log: &Path,
    safety: &MsawSource,
    check: Option<&Path>,
) -> Result<(String, bool), String> {
    let source = crate::input_log_file::open_log(log)?;
    let stopped = crate::log_stop::known(log);
    static REPLAYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = REPLAYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("oa-replay-{}-{serial}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|error| format!("replay audit directory: {error}"))?;
    let mut side = crate::input_log::InputSide::in_dir(&dir);
    if let MsawSource::Manifest(path) = safety {
        side.msaw_manifest = Some(path.clone());
    }
    let weather = crate::weather::WeatherReplay::new(crate::weather::store_of(log));
    crate::runtime::regional_replay_weather(runtime, weather.clone());
    // Every track, alert and state digest is still compared; the picture's are not from each of these
    // files to the next one shown.
    let and_missing = |mut text: String| {
        for line in weather.missing_lines() {
            text.push('\n');
            text.push_str(&line);
        }
        text
    };
    if let Some(note) = stopped {
        let live = check.map(crate::input_log_file::open_evidence).transpose();
        let replayed =
            live.and_then(|live| crate::stopped_replay::replay(runtime, &mut side, source, live));
        let _ = std::fs::remove_dir_all(&dir);
        let replayed = replayed.map(|(text, records)| (and_missing(text), records));
        let report = stopped_report(replayed, runtime, log, &note);
        return with_rule_notes(runtime, report).map(|text| (text, true));
    }
    let replayed = match check {
        Some(path) => crate::input_log_file::open_evidence(path).and_then(|live| {
            crate::input_log_file::replay_check(runtime, &mut side, source, live)
                .map(|records| format!("replay matches live evidence: {records} records"))
        }),
        None => match crate::input_log_file::replay_lines_from(runtime, &mut side, source) {
            (_, Some(fault)) => Err(crate::input_log_file::fault_text(&fault)),
            (lines, None) => Ok(lines.join("\n")),
        },
    };
    let _ = std::fs::remove_dir_all(&dir);
    let replayed = replayed.map(and_missing);
    // With no manifest to say how it closed, a command left with no outcome says that the log is not
    // a whole one, whatever its own last line is.
    let cut = close_of(log) == crate::stopped_replay::Close::NotStated
        && !crate::runtime::regional_open_entries(runtime)
            .waiting
            .is_empty();
    if closed_normally(log) && !cut {
        let report = replayed.and_then(|text| unapplied_report(text, runtime));
        return with_rule_notes(runtime, report).map(|text| (text, false));
    }
    // A session that was killed; its log may have stopped before it and left no word of it.
    let told = crate::stopped_replay::told_by_the_chain(runtime, log);
    let replayed = match &told {
        Some(note) => stopped_report(replayed.map(|text| (text, 0)), runtime, log, note),
        None => replayed.map(|text| crate::stopped_replay::with_outcomes(text, runtime, log, None)),
    };
    with_rule_notes(runtime, replayed).map(|text| (text, told.is_some()))
}

/// The report of the replay of a log that stopped as `note` says: what was replayed, the commands
/// whose outcome the log does not hold, the files that were looked for and not found, and last,
/// whether or not the replay matched, the stop.
fn stopped_report(
    replayed: Result<(String, u64), String>,
    runtime: &crate::runtime::RegionalRuntime,
    log: &Path,
    note: &crate::log_stop::StopNote,
) -> Result<String, String> {
    use crate::stopped_replay::{closing_lines, with_outcomes};
    let missing = not_found_line(runtime, log).map_or_else(String::new, |line| format!("\n{line}"));
    match replayed {
        Ok((text, records)) => {
            let text = with_outcomes(text, runtime, log, Some(note));
            let end = closing_lines(runtime, note, Some(records));
            Ok(format!("{text}{missing}\n{end}"))
        }
        Err(why) => Err(format!(
            "{why}{missing}\n{}",
            closing_lines(runtime, note, None)
        )),
    }
}

/// `replayed`, with what is said first, whether or not the replay matches or was checked, of a log
/// that does not state what it was run with, so it is run under the present rules.
fn with_rule_notes(
    runtime: &crate::runtime::RegionalRuntime,
    replayed: Result<String, String>,
) -> Result<String, String> {
    let separation = crate::runtime::regional_separation_unstated(runtime);
    let mut notes = String::new();
    for note in [
        separation.then_some(SEPARATION_RULE_CHANGED),
        crate::session_rules::changes_since(runtime),
    ]
    .into_iter()
    .flatten()
    {
        notes.push_str(note);
        notes.push('\n');
    }
    replayed
        .map(|text| format!("{notes}{text}"))
        .map_err(|why| format!("{notes}{why}"))
}

/// What a replay says first for a log with no settings record under a preset with a minimum below
/// 5 NM: such a log may be from before the rule changed.
pub(crate) const SEPARATION_RULE_CHANGED: &str =
    "SEPARATION RULE CHANGED: the log states no separation \
settings, so it is replayed under the present rule, which holds a track that is not eligible at 5 \
NM under every minimum below 5 NM (OA-CA-070). What an earlier build recorded under such a preset \
may differ.";

/// Whether the session that wrote `log` closed normally. The log's durable line is written by
/// its own close, which a killed session never makes; but a close can end incomplete after it (a
/// file did not answer), and then the session did not close normally. Where the session's output
/// is beside the log, its manifest and completion marker say which: a manifest with a
/// `close_incomplete` line, or a manifest with no `COMPLETE` marker beside it, is a close that did
/// not finish. The manifest is used only when it is this log's: it names the log by file name and
/// holds the log's hash (`-` where the close could not take it), and a manifest of another session
/// (another log, or the same name with other bytes) is not read. Where there is no manifest of this
/// log beside it the durable line is all there is to go by.
pub(crate) fn closed_normally(log: &Path) -> bool {
    if oa_sealed::open_regular(&crate::input_log_file::durable_path(log)).is_err() {
        return false;
    }
    let beside = log
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Ok(manifest) = oa_sealed::read(beside.join("manifest.tsv")) else {
        return true;
    };
    let manifest = String::from_utf8_lossy(&manifest);
    if !manifest_is_of(&manifest, log) {
        return true;
    }
    !manifest
        .lines()
        .any(|line| line.starts_with("close_incomplete\t"))
        && oa_sealed::open_regular(&beside.join("COMPLETE")).is_ok()
}

/// How the session that wrote `log` closed, by its manifest: one that finished has the marker of its
/// kind beside it.
pub(crate) fn close_of(log: &Path) -> crate::stopped_replay::Close {
    use crate::stopped_replay::Close;
    let Some(manifest) = manifest_beside(log) else {
        return Close::NotStated;
    };
    let says = |mark: &str| manifest.lines().any(|line| line.starts_with(mark));
    let marked = ["COMPLETE", crate::log_stop::PARTIAL_MARKER]
        .iter()
        .any(|marker| oa_sealed::open_regular(&log.with_file_name(marker)).is_ok());
    if !marked || says("close_incomplete\t") {
        return Close::Unfinished;
    }
    Close::InOrder {
        lost: says("entry_audit_lost\t") || says("entry_audit_uncounted\t"),
    }
}

/// The manifest beside `log`, when it is this log's.
pub(crate) fn manifest_beside(log: &Path) -> Option<String> {
    let manifest = oa_sealed::read(log.with_file_name("manifest.tsv")).ok()?;
    let manifest = String::from_utf8_lossy(&manifest).into_owned();
    manifest_is_of(&manifest, log).then_some(manifest)
}

/// Whether `manifest` names `log`: the file name, and the length and the hash of the ends of the
/// bytes the log has now ([`crate::input_log_identity`]; at most 128 KiB are read). This names the
/// log and does not check its contents.
pub(crate) fn manifest_is_of(manifest: &str, log: &Path) -> bool {
    let name = crate::operator::log_file_name(log);
    let Some(rest) = manifest
        .lines()
        .find_map(|line| line.strip_prefix(crate::input_log_file::INPUT_LOG_MARK))
    else {
        return false;
    };
    let Some((named, identity)) = rest.split_once('\t') else {
        return false;
    };
    if named != name {
        return false;
    }
    // A close that was given up wrote no identity: the name is all it says.
    identity == "-\t-" || crate::input_log_identity::log_identity(log).as_deref() == Ok(identity)
}

/// `text`, the replay of the log of a session that closed normally, followed by the list of commands
/// whose record is on the chain and that the log says were refused (see [`crate::entry_outcome`]): a
/// list, not an error and not a gap, and the verdict on the replay does not change for it. Except
/// that a command with no outcome is an error: the close waits for every entry, so none can be left.
pub(crate) fn unapplied_report(
    text: String,
    runtime: &crate::runtime::RegionalRuntime,
) -> Result<String, String> {
    let (listed, omitted) = crate::runtime::regional_unapplied(runtime);
    if listed.is_empty() && omitted == 0 {
        return Ok(text);
    }
    let mut lines: Vec<String> = listed
        .iter()
        .map(crate::entry_outcome::Unapplied::line)
        .collect();
    if omitted > 0 {
        lines.push(format!(
            "{}_omitted\t{omitted}",
            crate::entry_outcome::LINE_MARK
        ));
    }
    let no_outcome = listed
        .iter()
        .filter(|entry| entry.why == crate::entry_outcome::Why::NoOutcome)
        .count();
    if no_outcome > 0 {
        return Err(format!(
            "{no_outcome} accepted record(s) have no outcome in a session that closed normally; REPORT TO TECHNICIAN\n{}",
            lines.join("\n")
        ));
    }
    Ok(format!("{text}\n{}", lines.join("\n")))
}

/// Opens the input log when asked for, with the MSAW manifest path an audited replay needs.
fn open_input_log(
    request: &SessionRequest<'_>,
    setup: &SessionRuntimeSetup,
) -> Result<Option<FileLog>, String> {
    request
        .input_log
        .map(|path| recording_log(path, regional_adaptation_sha256(&setup.runtime)))
        .transpose()
}

/// The input log of a run over a recording. It is gone through as fast as the machine goes with
/// nobody at its picture: its wait for room is back pressure, and the log is whole.
fn recording_log(path: &Path, adaptation: [u8; 32]) -> Result<FileLog, String> {
    let mut log = FileLog::create(path, adaptation)?;
    log.set_pacing(crate::durable_sync::Pacing::Unpaced);
    Ok(log)
}

fn refuse_unlisted(context: &mut SessionFrameContext<'_, '_, '_>, rows: u64) -> Result<(), String> {
    match context.log.as_deref_mut() {
        Some(log) => log
            .apply_strict(context.runtime, &LogInput::RefuseUnlisted { rows })
            .map(|_| ()),
        None => crate::runtime::regional_refuse_unlisted_rows(context.runtime, rows),
    }
}

fn refuse_row(
    context: &mut SessionFrameContext<'_, '_, '_>,
    row: &crate::runtime::RejectedRow,
) -> Result<(), String> {
    match context.log.as_deref_mut() {
        Some(log) => {
            let input = LogInput::RefuseRow {
                line: row.line,
                kind: row.kind,
            };
            log.apply_strict(context.runtime, &input).map(|_| ())
        }
        None => crate::runtime::regional_refuse_row(context.runtime, row.line, row.kind),
    }
}

/// One cutoff step, through the input log when there is one.
fn step_cutoff(
    context: &mut SessionFrameContext<'_, '_, '_>,
    batch: &ReceiptBatch,
) -> Result<Option<crate::runtime::RegionalFrame>, String> {
    feed_radar(context, batch.receipt_ns)?;
    feed_weather(context, batch.receipt_ns)?;
    if let Some(log) = context.log.as_deref_mut() {
        let input = match context.performance_data {
            Some(data) => LogInput::StepPerformance {
                batch: batch.clone(),
                envelopes: data.envelopes.clone(),
                stamp: crate::commands::read_stamp(),
            },
            None => LogInput::Step {
                batch: batch.clone(),
                stamp: crate::commands::read_stamp(),
            },
        };
        let applied = log.apply_strict(context.runtime, &input)?;
        return Ok(applied.frame.map(|frame| *frame));
    }
    match context.performance_data {
        Some(data) => crate::runtime::regional_step_with_performance_optional(
            context.runtime,
            batch,
            &data.envelopes,
        ),
        None => crate::runtime::regional_step_optional(context.runtime, batch),
    }
}

/// Gives the fusion the radar rows received at or before `receipt_ns`, through the input log when
/// there is one, before the cutoff that applies them (OA-REG-098).
fn feed_radar(
    context: &mut SessionFrameContext<'_, '_, '_>,
    receipt_ns: i64,
) -> Result<(), String> {
    let Some(feed) = context.fusion_feed.as_mut() else {
        return Ok(());
    };
    while let Some(rows) = feed.next_record(receipt_ns, crate::input_log::MAX_RADAR_ROWS_PER_RECORD)
    {
        let rows = match context.log.as_deref_mut() {
            Some(log) => {
                let input = LogInput::Radar(rows);
                log.apply_strict(context.runtime, &input)?;
                let LogInput::Radar(rows) = input else {
                    return Err("radar record changed in the log".into());
                };
                rows
            }
            None => {
                crate::runtime::regional_offer_radar(context.runtime, &rows)?;
                rows
            }
        };
        feed.recycle(rows);
    }
    Ok(())
}

/// Gives the engine what the weather directory has at `receipt_ns`, through the input log when
/// there is one, before the cutoff whose frame shows it (OA-WX-021).
fn feed_weather(
    context: &mut SessionFrameContext<'_, '_, '_>,
    receipt_ns: i64,
) -> Result<(), String> {
    let Some(watch) = context.weather.as_mut() else {
        return Ok(());
    };
    for event in watch.before_cutoff(receipt_ns) {
        let input = crate::weather::take(context.runtime, event);
        match context.log.as_deref_mut() {
            Some(log) => {
                log.apply_strict(context.runtime, &input)?;
            }
            None => crate::input_log::apply_weather_unlogged(context.runtime, &input)?,
        }
    }
    Ok(())
}

fn run_session_cutoff(
    context: &mut SessionFrameContext<'_, '_, '_>,
    batch: &ReceiptBatch,
) -> Result<Option<crate::runtime::RegionalFrame>, String> {
    let frame = step_cutoff(context, batch)?;
    match frame {
        Some(frame) => {
            if context.options.recorded_hour.is_some() {
                merge_cutoff_audit_peaks(&mut context.hour_summary, frame.cutoff_audit);
            }
            Ok(Some(frame))
        }
        None => {
            if context.options.recorded_hour.is_none() {
                return Ok(None);
            }
            let source_only_audit = crate::runtime::regional_last_cutoff_audit(context.runtime);
            merge_cutoff_audit_peaks(&mut context.hour_summary, source_only_audit);
            let declared_tick = empty_receipt_batch(batch.receipt_ns);
            let frame = step_cutoff(context, &declared_tick)?;
            frame
                .ok_or_else(|| "declared recorded-hour tick did not produce a frame".to_owned())
                .map(Some)
        }
    }
}

fn render_session_batch(
    context: &mut SessionFrameContext<'_, '_, '_>,
    batch: ReceiptBatch,
) -> Result<(), String> {
    let step_started = Instant::now();
    if let Some(radar) = context.radar.as_mut() {
        // The 3 NM mode reads the radar plots and feeds as of this frame, before the frame is made.
        radar.admit(batch.receipt_ns);
        radar.update_feeds(batch.receipt_ns);
        radar.last_markers(&mut context.radar_markers);
        crate::runtime::regional_set_radar(
            context.runtime,
            radar.sites(),
            radar.reports(),
            radar.feeds(),
            &context.radar_markers,
            batch.receipt_ns,
        );
        radar.clear_reports();
        radar.note_unrecorded(crate::runtime::regional_radar_unrecorded(context.runtime));
    }
    let Some(frame) = run_session_cutoff(context, &batch)? else {
        return Ok(());
    };
    if context
        .options
        .recorded_hour
        .is_some_and(|window| !recorded_hour_batch_is_display(window, &batch))
    {
        context.processed_warmup_frames = context
            .processed_warmup_frames
            .checked_add(1)
            .ok_or("warmup frame count overflow")?;
        return Ok(());
    }
    let step_ns = elapsed_ns(step_started);
    if let Some(radar) = context.radar.as_mut() {
        radar
            .publish_frame(frame.sequence, batch.receipt_ns)
            .map_err(|error| error.to_string())?;
    }
    let name = format!("frame-{:04}.txt", frame.sequence);
    let legacy_evidence = if context.hour_rows.is_none() {
        let evidence = format!("OA_REGIONAL_FRAME\t1\n{frame:#?}\n");
        if evidence.len() > MAX_FRAME_REPORT_BYTES {
            return Err("frame report byte budget exceeded".into());
        }
        write_new(&context.output.join(&name), evidence.as_bytes())?;
        Some(evidence)
    } else {
        None
    };
    let render_started = Instant::now();
    let pixels = regional_pixels(context.runtime)?;
    let mut ppm = Vec::new();
    let spec = regional_frame_spec(context.runtime)?;
    oa_display::ppm::write_ppm(&mut ppm, &spec, pixels)
        .map_err(|error| format!("frame encoding: {error}"))?;
    let image = format!("frame-{:04}.ppm", frame.sequence);
    write_new(&context.output.join(&image), &ppm)?;
    let render_ns = elapsed_ns(render_started);
    let image_sha = oa_sha256::sha256(&ppm);
    let compact_report = if let Some(rows) = &mut context.hour_rows {
        let (row, current) =
            recorded_hour_frame_row(&frame, &batch, step_ns, render_ns, &image_sha);
        rows.push_str(&row);
        add_hour_summary(&mut context.hour_summary, current);
        Some(format!(
            "{}tracker_stats\t{:?}\nmeasurement_rejections\t{}\nduplicate_rows_replaced\t{}\n",
            recorded_hour_compact_frame_report(&row)?,
            frame.surveillance.tracker_stats,
            frame.surveillance.measurement_rejections,
            frame.surveillance.duplicate_rows_replaced,
        ))
    } else {
        None
    };
    let evidence = compact_report
        .or(legacy_evidence)
        .ok_or("frame report selection is inconsistent")?;
    if evidence.len() > MAX_FRAME_REPORT_BYTES {
        return Err("frame report byte budget exceeded".into());
    }
    if context.options.recorded_hour.is_some() {
        write_new(&context.output.join(&name), evidence.as_bytes())?;
    }
    let report_sha = oa_sha256::to_hex(&oa_sha256::sha256(evidence.as_bytes()));
    append_frame_manifest(context, &frame, &name, &report_sha, &image, &image_sha);
    context.processed_frames = context
        .processed_frames
        .checked_add(1)
        .ok_or("rendered frame count overflow")?;
    Ok(())
}

fn add_hour_summary(total: &mut RecordedHourSummary, current: RecordedHourSummary) {
    total.tracks_total = total.tracks_total.saturating_add(current.tracks_total);
    total.tracks_peak = total.tracks_peak.max(current.tracks_peak);
    total.low_quality_total = total
        .low_quality_total
        .saturating_add(current.low_quality_total);
    total.low_quality_peak = total.low_quality_peak.max(current.low_quality_peak);
    total.tentative_total = total
        .tentative_total
        .saturating_add(current.tentative_total);
    total.tentative_peak = total.tentative_peak.max(current.tentative_peak);
    total.ca_episode_onsets = total
        .ca_episode_onsets
        .saturating_add(current.ca_episode_onsets);
    total.msaw_episode_onsets = total
        .msaw_episode_onsets
        .saturating_add(current.msaw_episode_onsets);
    total.msaw_caution_onsets = total
        .msaw_caution_onsets
        .saturating_add(current.msaw_caution_onsets);
    total.msaw_warning_onsets = total
        .msaw_warning_onsets
        .saturating_add(current.msaw_warning_onsets);
    total.tracks_not_shown_total = total
        .tracks_not_shown_total
        .saturating_add(current.tracks_not_shown_total);
    total.live_without_row_total = total
        .live_without_row_total
        .saturating_add(current.live_without_row_total);
    total.tracks_dropped_total = total
        .tracks_dropped_total
        .saturating_add(current.tracks_dropped_total);
    total.alerting_track_dropped_total = total
        .alerting_track_dropped_total
        .saturating_add(current.alerting_track_dropped_total);
    total.source_clock_regressions_total = total
        .source_clock_regressions_total
        .saturating_add(current.source_clock_regressions_total);
    total.final_tracker_stats = current.final_tracker_stats;
    total.cutoff_measurement_events_peak = total
        .cutoff_measurement_events_peak
        .max(current.cutoff_measurement_events_peak);
    total.cutoff_clear_events_peak = total
        .cutoff_clear_events_peak
        .max(current.cutoff_clear_events_peak);
    total.cutoff_non_applicable_phase_events_peak = total
        .cutoff_non_applicable_phase_events_peak
        .max(current.cutoff_non_applicable_phase_events_peak);
    total.cutoff_non_applicable_phase_audit_retained_peak = total
        .cutoff_non_applicable_phase_audit_retained_peak
        .max(current.cutoff_non_applicable_phase_audit_retained_peak);
    total.cutoff_non_applicable_phase_dropped_peak = total
        .cutoff_non_applicable_phase_dropped_peak
        .max(current.cutoff_non_applicable_phase_dropped_peak);
}

fn merge_cutoff_audit_peaks(total: &mut RecordedHourSummary, audit: crate::session::CutoffAudit) {
    total.cutoff_measurement_events_peak = total
        .cutoff_measurement_events_peak
        .max(audit.measurement_events);
    total.cutoff_clear_events_peak = total.cutoff_clear_events_peak.max(audit.clear_events);
    total.cutoff_non_applicable_phase_events_peak = total
        .cutoff_non_applicable_phase_events_peak
        .max(audit.non_applicable_phase_events);
    total.cutoff_non_applicable_phase_audit_retained_peak = total
        .cutoff_non_applicable_phase_audit_retained_peak
        .max(audit.non_applicable_phase_audit_retained);
    total.cutoff_non_applicable_phase_dropped_peak = total
        .cutoff_non_applicable_phase_dropped_peak
        .max(audit.non_applicable_phase_dropped);
}

fn append_frame_manifest(
    context: &mut SessionFrameContext<'_, '_, '_>,
    frame: &crate::runtime::RegionalFrame,
    name: &str,
    report_sha: &str,
    image: &str,
    image_sha: &[u8; 32],
) {
    if context.options.recorded_hour.is_some() {
        context.manifest.push_str(&format!(
            "frame\t{}\t{}\t{}\t{}\t{}\t{}\n",
            frame.sequence,
            frame.input.receipt_ns,
            name,
            report_sha,
            image,
            oa_sha256::to_hex(image_sha)
        ));
    } else {
        context.manifest.push_str(&format!(
            "frame\t{}\t{}\t{}\t{}\t{}\n",
            frame.sequence,
            frame.input.receipt_ns,
            name,
            report_sha,
            oa_sha256::to_hex(image_sha)
        ));
    }
}

fn write_recorded_hour_outputs(
    context: &mut SessionFrameContext<'_, '_, '_>,
) -> Result<(), String> {
    let Some(rows) = context.hour_rows.take() else {
        return Ok(());
    };
    let window = context
        .options
        .recorded_hour
        .ok_or("hour report lacks its window")?;
    if context.processed_frames != context.frame_count
        || context.processed_warmup_frames != window.warmup_frame_count()
    {
        return Err("recorded-hour output did not contain its declared frame steps".into());
    }
    let mut summary = format!(
        "OA_REGIONAL_HOUR_SUMMARY\t1\nframes\t{}\nadmitted_input_events\t{}\ntracks_mean_milli\t{}\ntracks_peak\t{}\nlow_quality_confirmed_mean_milli\t{}\nlow_quality_confirmed_peak\t{}\ntentative_tracks_mean_milli\t{}\ntentative_tracks_peak\t{}\nca_episode_onsets\t{}\nmsaw_episode_onsets\t{}\nmsaw_caution_transition_onsets\t{}\nmsaw_warning_transition_onsets\t{}\ncutoff_measurement_events_peak\t{}\ncutoff_clear_events_peak\t{}\ncutoff_non_applicable_phase_events_peak\t{}\ncutoff_non_applicable_phase_audit_retained_peak\t{}\ncutoff_non_applicable_phase_dropped_peak\t{}\nsource_time_domain\tOA-RS-v1-unqualified-source-ns\nsource_window_start_ns_inclusive\t{}\nsource_window_end_ns_exclusive\t{}\nrender_cutoff_clock_basis\tOA-RS-v1-ceiling-receipt-cutoff-ns\nrender_cutoff_start_ns_exclusive\t{}\nrender_cutoff_end_ns_inclusive\t{}\n",
        context.frame_count,
        context.admitted_event_total,
        context.hour_summary.tracks_total.saturating_mul(1000) / context.frame_count as u64,
        context.hour_summary.tracks_peak,
        context.hour_summary.low_quality_total.saturating_mul(1000) / context.frame_count as u64,
        context.hour_summary.low_quality_peak,
        context.hour_summary.tentative_total.saturating_mul(1000) / context.frame_count as u64,
        context.hour_summary.tentative_peak,
        context.hour_summary.ca_episode_onsets,
        context.hour_summary.msaw_episode_onsets,
        context.hour_summary.msaw_caution_onsets,
        context.hour_summary.msaw_warning_onsets,
        context.hour_summary.cutoff_measurement_events_peak,
        context.hour_summary.cutoff_clear_events_peak,
        context.hour_summary.cutoff_non_applicable_phase_events_peak,
        context
            .hour_summary
            .cutoff_non_applicable_phase_audit_retained_peak,
        context.hour_summary.cutoff_non_applicable_phase_dropped_peak,
        window.start_ns,
        window.end_ns,
        window.start_ns,
        window.end_ns,
    );
    summary.push_str(&format!(
        "tracks_not_shown_total\t{}\nlive_without_row_total\t{}\ntracks_dropped_total\t{}\nalerting_track_dropped_total\t{}\nsource_clock_regressions_total\t{}\n",
        context.hour_summary.tracks_not_shown_total,
        context.hour_summary.live_without_row_total,
        context.hour_summary.tracks_dropped_total,
        context.hour_summary.alerting_track_dropped_total,
        context.hour_summary.source_clock_regressions_total,
    ));
    for (name, value) in
        crate::track_counts::tracker_counters(&context.hour_summary.final_tracker_stats)
    {
        summary.push_str(&format!("tracker_final_{name}\t{value}\n"));
    }
    // The onset ledger is started with the hour's frames; a caller that bypassed that has none.
    let onsets = crate::runtime::regional_take_ca_onsets(context.runtime);
    if let Some(onsets) = &onsets {
        summary.push_str(&onsets.summary());
    }
    write_new(&context.output.join("frame-index.tsv"), rows.as_bytes())?;
    write_new(&context.output.join("hour-summary.tsv"), summary.as_bytes())?;
    context.manifest.push_str(&format!(
        "frame_index\tframe-index.tsv\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(rows.as_bytes())),
    ));
    if let Some(onsets) = onsets {
        let tsv = onsets.tsv();
        write_new(&context.output.join("ca_onsets.tsv"), tsv.as_bytes())?;
        context.manifest.push_str(&format!(
            "ca_onsets\tca_onsets.tsv\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(tsv.as_bytes())),
        ));
    }
    context.manifest.push_str(&format!(
        "hour_summary\thour-summary.tsv\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(summary.as_bytes())),
    ));
    Ok(())
}

/// The manual quarantine handoff, through the input log when there is one.
fn acknowledge_quarantine(
    request: &QuarantineReleaseOptions,
    runtime: &mut crate::runtime::RegionalRuntime,
    log: Option<&mut FileLog>,
) -> Result<crate::runtime::QuarantineMaintenanceReceipt, String> {
    let Some(log) = log else {
        return regional_acknowledge_quarantine_before_commit(
            runtime,
            QuarantineMaintenanceRequest {
                source: request.source,
                expected_identity: request.identity,
                audit_log: &request.audit_log,
                expected_checkpoint: request.audit_checkpoint,
                principal_registry: &request.principal_registry,
                principal: request.principal,
                time_ns: request.time_ns,
                manual_handoff_ref: &request.manual_handoff_ref,
            },
        );
    };
    let side = log.side_mut();
    side.quarantine_audit_path = Some(request.audit_log.clone());
    side.quarantine_chain = Some(request.audit_checkpoint);
    let ack = crate::input_log_more::QuarantineAck {
        identity: request.identity,
        principal: request.principal,
        time_ns: request.time_ns,
        manual_handoff_ref: request.manual_handoff_ref.clone(),
        registry: request.registry_text.clone(),
    };
    let applied = log.apply_strict(runtime, &LogInput::QuarantineAck(Box::new(ack)))?;
    match applied.outcome {
        crate::input_log::Outcome::Ack(receipt) => Ok(receipt),
        _ => Err("quarantine handoff returned no receipt".into()),
    }
}

/// Writes the run's last files, its last inputs with them, and gives back the manifest, which is
/// written once the log is closed ([`publish_session_output`]).
fn finish_session_output(
    request: &SessionRequest<'_>,
    setup: &mut SessionRuntimeSetup,
    output: SessionOutput,
    log: Option<&mut FileLog>,
) -> Result<String, String> {
    let runtime = &mut setup.runtime;
    let activation = &setup.activation;
    let output_path = request.output;
    let quarantine_release = request.quarantine_release;
    let mut manifest = output.manifest;
    let mut processor_report = output.processor_report;
    if let Some(request) = quarantine_release {
        let receipt = acknowledge_quarantine(request, runtime, log)?;
        let stats = regional_quarantine_stats(runtime)?;
        let report = format!(
            "OA_REGIONAL_QUARANTINE_MAINTENANCE\t1\nsource\t{:?}\nsource_instance\t{}\nitem_id\t{}\nreasons\t{}\nclock_domain_id\t{}\ncompleted_at_ns\t{}\nmanual_handoff_ref\t{}\naudit_count\t{}\naudit_tail\t{}\nsource_stats\t{stats:?}\n",
            receipt.event.identity.source,
            receipt.event.identity.source_instance,
            receipt.event.identity.item_id,
            receipt.event.reasons.0,
            receipt.event.clock_domain_id,
            receipt.event.completed_at_ns,
            request.manual_handoff_ref,
            receipt.audit_checkpoint.count,
            oa_sha256::to_hex(&receipt.audit_checkpoint.tail),
        );
        if report.len() > 4096 {
            return Err("quarantine maintenance report exceeds its fixed bound".into());
        }
        write_new(
            &output_path.join("quarantine-maintenance.tsv"),
            report.as_bytes(),
        )?;
        manifest.push_str(&format!(
            "quarantine_maintenance\tquarantine-maintenance.tsv\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(report.as_bytes()))
        ));
    }
    if let Some(local_activation) = activation.as_ref() {
        let report = crate::processor_inventory::check_active_runtime_adaptation(
            runtime,
            local_activation,
            crate::processor_inventory::observed_unix_time_ns(),
        )
        .map_err(str::to_owned)?;
        processor_report.push_str(&oa_adapt::local_inventory::render_processor_report_tsv(
            "ON_DEMAND",
            &report,
        ));
        if report.status != oa_adapt::local_inventory::LocalInventoryStatus::Match {
            write_new(
                &output_path.join("processor-report.tsv"),
                processor_report.as_bytes(),
            )?;
            return Err(format!(
                "on-demand issued adaptation check reported {:?}; loaded model retained and disk model not adopted",
                report.status
            ));
        }
    }
    // The wake alert log, only when the run gave a wake config (OA-DSP-158).
    if let Some(tsv) = crate::runtime::regional_wake_log_tsv(runtime) {
        write_new(&output_path.join("wake-alerts.tsv"), tsv.as_bytes())?;
        manifest.push_str(&format!(
            "wake_alerts\twake-alerts.tsv\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(tsv.as_bytes()))
        ));
    }
    write_new(
        &output_path.join("processor-report.tsv"),
        processor_report.as_bytes(),
    )?;
    manifest.push_str(&format!(
        "processor_report_sha256\t{}\n",
        oa_sha256::to_hex(&oa_sha256::sha256(processor_report.as_bytes()))
    ));
    Ok(manifest)
}

/// Writes the manifest and the completion marker. The log is closed before them, so that a log
/// that stopped is stated in the manifest and the run is not marked complete: `closed` is what its
/// close left, with where it is.
fn publish_session_output(
    output_path: &Path,
    mut manifest: String,
    closed: Option<(&Path, crate::input_log_file::LogSummary)>,
) -> Result<(), String> {
    let stopped = closed.and_then(|(path, summary)| {
        let note = summary.note?;
        manifest.push_str(&crate::operator::input_log_line(path));
        manifest.push_str(&crate::operator::stopped_log_lines(
            &note,
            summary.stop_file_missing.as_deref(),
        ));
        Some(note)
    });
    write_new(&output_path.join("manifest.tsv"), manifest.as_bytes())?;
    let directory = oa_sealed::open(output_path).map_err(|e| e.to_string())?;
    directory.sync_all().map_err(|e| e.to_string())?;
    if stopped.is_some() {
        return crate::operator::write_completion_marker(
            output_path,
            manifest.as_bytes(),
            stopped.as_ref(),
            &directory,
        );
    }
    let complete = output_path.join("COMPLETE");
    if let Err(error) = write_new(
        &complete,
        format!(
            "{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(manifest.as_bytes()))
        )
        .as_bytes(),
    ) {
        // Never leave an apparently valid commit marker after a write or durability failure.
        let cleanup = std::fs::remove_file(&complete);
        return Err(format!(
            "completion marker failed: {error}; cleanup={cleanup:?}"
        ));
    }
    if let Err(error) = directory.sync_all() {
        let cleanup = std::fs::remove_file(&complete);
        return Err(format!(
            "completion directory sync failed: {error}; cleanup={cleanup:?}"
        ));
    }
    Ok(())
}

/// Executes one bounded run with optional exact-window schedule metadata.
pub fn run_session_with_options_and_quarantine_release(
    bytes: &[u8],
    output: &Path,
    source: &ModelSource,
    safety: &MsawSource,
    performance: Option<&Path>,
    options: RegionalSessionOptions,
    quarantine_release: Option<&QuarantineReleaseOptions>,
) -> Result<(), String> {
    run_session_with_radar(
        SessionInput {
            bytes,
            radar: None,
            input_log: None,
            entry_audit: None,
            weather: None,
        },
        output,
        source,
        safety,
        performance,
        options,
        quarantine_release,
    )
}

/// The input of a session: the whole file and, for a version-2 recording, its radar split.
// A7.2: cold shell struct.
#[derive(Clone, Copy)]
pub struct SessionInput<'a> {
    /// The whole file; its digest is the manifest's `input_sha256`.
    pub bytes: &'a [u8],
    /// The split of a version-2 recording. The session computes from its ordinary rows alone
    /// and also publishes `radar-frames.tsv`.
    pub radar: Option<&'a crate::radar_input::RadarSide>,
    /// Write every input to this new hash-chained log, and the per-record evidence beside it.
    pub input_log: Option<&'a Path>,
    /// A new file for the entry audit chain (`--entry-audit`). A session whose input holds
    /// controller entries does not start without it (OA-AUDIT-017).
    pub entry_audit: Option<&'a Path>,
    /// The directory of weather files and the settings of the layer (OA-WX-021); `None` draws no
    /// weather and leaves the session as it was, byte for byte.
    pub weather: Option<(&'a Path, crate::weather::WeatherSetup)>,
}

/// As [`run_session_with_options_and_quarantine_release`], with the input's radar split.
pub fn run_session_with_radar(
    input: SessionInput<'_>,
    output: &Path,
    source: &ModelSource,
    safety: &MsawSource,
    performance: Option<&Path>,
    options: RegionalSessionOptions,
    quarantine_release: Option<&QuarantineReleaseOptions>,
) -> Result<(), String> {
    let lines = crate::training::live_recording_bytes(input.bytes, "--input")?;
    let request = SessionRequest {
        bytes: input.bytes,
        lines: &lines,
        output,
        source,
        safety,
        performance,
        options,
        quarantine_release,
        radar: input.radar,
        input_log: input.input_log,
        weather: input.weather,
    };
    validate_session_request(&request)?;
    let mut setup = prepare_session_runtime(&request)?;
    let budget = crate::runtime::regional_cutoff_budget(&setup.runtime);
    let admission = admit_session_input(&request, setup.profile, budget)?;
    let first_render_receipt_ns = admission
        .batches
        .first_actual_or_declared_receipt_ns(&setup.runtime, admission.first_receipt_ns)?;
    if input.entry_audit.is_none() && admission.batches.holds_controller_entries() {
        return Err(NO_ENTRY_AUDIT_OPTION.into());
    }
    let mut log = open_input_log(&request, &setup)?;
    if let Some(path) = input.entry_audit {
        oa_sealed::refuse(path)?;
        crate::operator::start_entry_audit_at(&mut setup.runtime, log.as_mut(), path)?;
    }
    let auxiliary = load_session_auxiliary(
        &request,
        &mut setup.runtime,
        first_render_receipt_ns,
        log.as_mut(),
    )?;
    // After the digests of the files the run was given, which are the first records of its log.
    if let Some(log) = log.as_mut() {
        crate::input_log_audit::start(log, &mut setup.runtime)?;
    }
    let output = initialize_session_output(&request, &setup, &admission, &auxiliary, budget)?;
    let rendered = render_session_frames(
        &mut setup,
        admission,
        &auxiliary,
        request.output,
        options,
        output,
        log.as_mut(),
    )?;
    let finished = finish_session_output(&request, &mut setup, rendered, log.as_mut());
    let summary = log.map(|mut log| {
        // No entry is left waiting for its record when the run ends.
        log.drain_entries(&mut setup.runtime);
        let summary = log.finish();
        eprintln!("{}", summary.line());
        summary
    });
    if let Some((path, _)) = crate::runtime::regional_entry_chain(&setup.runtime) {
        let (_, lost) = crate::entry_audit::chain_gap(&path);
        if lost > 0 {
            eprintln!(
                "entry audit chain: {lost} record(s) could not be written; REPORT TO TECHNICIAN"
            );
        }
    }
    let closed = request.input_log.zip(summary);
    finished.and_then(|manifest| publish_session_output(request.output, manifest, closed))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod recorded_hour_tests {
    use super::*;
    use crate::input::{EventKind, FlightOperation as EventFlightOperation, Identity, SourceKind};
    use crate::runtime::regional_step;
    use std::sync::atomic::{AtomicU64, Ordering};

    static WARMUP_OUTPUT_TEST_ID: AtomicU64 = AtomicU64::new(0);
    static REVIEW_OUTPUT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    fn append_review_airport(
        model: &mut Model,
        ident: &str,
        alternate: &str,
    ) -> Result<(i32, i32), String> {
        let latitude = *model
            .points
            .lat
            .get(1)
            .ok_or("synthetic fixture point missing")?;
        let longitude = *model
            .points
            .lon
            .get(1)
            .ok_or("synthetic fixture point missing")?;
        let intern = |model: &mut Model, text: &str| -> Result<model::StrIx, String> {
            let raw = model
                .strings
                .offsets
                .len()
                .checked_sub(1)
                .ok_or("invalid synthetic string table")?;
            let index = model::StrIx::new(u32::try_from(raw).map_err(|_| "string index overflow")?);
            model.strings.text.push_str(text);
            model.strings.offsets.push(
                u32::try_from(model.strings.text.len()).map_err(|_| "string length overflow")?,
            );
            Ok(index)
        };
        let ident_ix = intern(model, ident)?;
        let alternate_ix = intern(model, alternate)?;
        let region_ix = intern(model, "K5")?;
        model.points.kind.push(model::point_kind::AIRPORT);
        model.points.lat.push(latitude);
        model.points.lon.push(longitude);
        model.points.elev_ft.push(model::ELEV_NONE);
        model.points.ident.push(ident_ix);
        model.points.alt_ident.push(alternate_ix);
        model.points.region.push(region_ix);
        model.points.scope.push(model::StrIx::NONE);
        model.points.name.push(model::StrIx::NONE);
        model::bit_push(&mut model.points.src_nasr, false);
        model::bit_push(&mut model.points.src_cifp, false);
        model::bit_push(&mut model.points.in_area, true);
        model::bit_push(&mut model.points.cls_b, false);
        model::bit_push(&mut model.points.cls_c, false);
        model::bit_push(&mut model.points.cls_d, false);
        model::bit_push(&mut model.points.cls_e, false);
        Ok((latitude, longitude))
    }

    fn synthetic_hour_runtime() -> crate::runtime::RegionalRuntime {
        let model = crate::cli::synthetic_model().expect("public synthetic adaptation");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("snapshot encoding");
        regional_new_with_profile_and_quarantine_audit_checkpoint(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            regional_cli_runtime_profile(RegionalCliProfile::RecordedHourRendered),
            oa_audit_core::genesis(),
        )
        .expect("synthetic runtime")
    }

    fn synthetic_warmup_runtime(window: RecordedHourWindow) -> crate::runtime::RegionalRuntime {
        let model = crate::cli::synthetic_model().expect("public synthetic adaptation");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("snapshot encoding");
        let mut profile = DEFAULT_REGIONAL_RUN_PROFILE;
        profile.surveillance.max_frames = window.replay_frame_count();
        profile.max_events_per_receipt = RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT;
        regional_new_with_profile_and_quarantine_audit_checkpoint(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
            profile,
            oa_audit_core::genesis(),
        )
        .expect("small warmup runtime")
    }

    fn event(receipt_ns: i64, sequence: u64) -> NormalizedEvent {
        event_with_callsign(receipt_ns, sequence, None)
    }

    fn event_with_callsign(
        receipt_ns: i64,
        sequence: u64,
        track_callsign: Option<[u8; 8]>,
    ) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns: receipt_ns,
            sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: 0xabc123,
            },
            centre: *b"ZAU1",
            kind: EventKind::Position {
                latitude_e7: 410_000_000,
                longitude_e7: -870_000_000,
                altitude_ft: Some(10_000),
                east_mmps: 0,
                north_mmps: 0,
                vertical_rate_fpm: None,
                track_callsign,
                accuracy: crate::input::PositionAccuracy::FIXED_10M,
                squawk: None,
            },
        }
    }

    // Mutation killed: publishing the default capacity for recorded-hour settings instead
    // of the budget stored by that session runtime.
    #[test]
    fn published_settings_match_the_runtime_cutoff_budget() {
        let start = 1_800_000_000_000_000_000i64;
        let second = crate::surveillance::SECOND_NS;
        let window = RecordedHourWindow::new(start, start + 60 * second)
            .expect("valid recorded-hour window");
        let source = ModelSource::Synthetic;
        let safety = MsawSource::Disabled;

        for profile in [
            RegionalCliProfile::Default,
            RegionalCliProfile::RecordedHourRendered,
        ] {
            let options = RegionalSessionOptions {
                profile,
                recorded_hour: (profile == RegionalCliProfile::RecordedHourRendered)
                    .then_some(window),
                review_view: None,
                display: Default::default(),
                route_conform: None,
                crda: None,
                mci: None,
                code_bank: None,
                sua: None,
                wake: None,
                separation: None,
            };
            let input_event = event(start + second, 1);
            let bytes = crate::recordings::serialize_recorded_events(&[input_event])
                .expect("synthetic normalized settings input");
            let output = std::env::temp_dir().join(format!(
                "oa-regional-settings-budget-{}-{}",
                std::process::id(),
                REVIEW_OUTPUT_TEST_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&output);
            let request = SessionRequest {
                bytes: bytes.as_bytes(),
                lines: bytes.as_bytes(),
                output: &output,
                source: &source,
                safety: &safety,
                performance: None,
                options,
                quarantine_release: None,
                radar: None,
                input_log: None,
                weather: None,
            };

            validate_session_request(&request).expect("valid session request");
            let setup = prepare_session_runtime(&request).expect("prepared session runtime");
            let budget = crate::runtime::regional_cutoff_budget(&setup.runtime);
            let admission = admit_session_input(&request, setup.profile, budget)
                .expect("input admitted with runtime budget");
            let auxiliary = SessionAuxiliary {
                performance_data: None,
                safety_data: None,
                safety_manifest_sha: None,
                weather: None,
            };
            initialize_session_output(&request, &setup, &admission, &auxiliary, budget)
                .expect("published session settings");

            let settings = std::fs::read_to_string(output.join("settings.tsv"))
                .expect("published settings file");
            assert!(settings.contains(&format!(
                "max_events_per_receipt\t{}\n",
                crate::runtime::regional_cutoff_budget(&setup.runtime).limit()
            )));
            std::fs::remove_dir_all(output).expect("remove synthetic output tree");
        }
    }

    fn flight_event(
        receipt_ns: i64,
        sequence: u64,
        source_message_id: u64,
        gufi: u128,
        address: u32,
        operation: EventFlightOperation,
    ) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns: receipt_ns,
            sequence,
            source_message_id: Some(source_message_id),
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: gufi,
                aircraft_address: address,
            },
            centre: *b"ZAU1",
            kind: EventKind::Flight(operation),
        }
    }

    // Mutation killed: left-closed cutoff admission drops the importer’s final ceiling bucket;
    // omitting empty ticks loses one-second steps, and replaying a batch duplicates events.
    #[test]
    fn hour_schedule_runs_every_tick_and_places_events_once() {
        let start = 1_800_000_000_000_000_000i64;
        let window =
            RecordedHourWindow::new(start, start + RECORDED_HOUR_NS).expect("valid hour window");
        let batches = vec![
            ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: start + crate::surveillance::SECOND_NS,
                source_clock_regressions: 0,
                events: vec![event(start + crate::surveillance::SECOND_NS, 1)],
            },
            ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: start + 3 * crate::surveillance::SECOND_NS,
                source_clock_regressions: 0,
                events: vec![event(start + 3 * crate::surveillance::SECOND_NS, 2)],
            },
            ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: start + RECORDED_HOUR_NS,
                source_clock_regressions: 0,
                events: vec![event(start + RECORDED_HOUR_NS, 3)],
            },
        ];
        let input_event_count = batches
            .iter()
            .map(|batch| batch.events.len())
            .sum::<usize>();
        let ticks = fill_recorded_hour_ticks(batches, window).expect("full tick schedule");
        assert_eq!(ticks.len(), RECORDED_HOUR_FRAMES);
        assert_eq!(
            ticks.first().map(|batch| batch.receipt_ns),
            Some(window.start_ns + crate::surveillance::SECOND_NS)
        );
        assert_eq!(
            ticks.last().map(|batch| batch.receipt_ns),
            Some(window.end_ns)
        );
        assert!(ticks.first().is_some_and(|batch| !batch.events.is_empty()));
        assert!(ticks.get(1).is_some_and(|batch| batch.events.is_empty()));
        assert_eq!(
            ticks.iter().map(|batch| batch.events.len()).sum::<usize>(),
            input_event_count
        );
        assert!(ticks.get(2).is_some_and(|batch| !batch.events.is_empty()));
        assert!(ticks
            .last()
            .is_some_and(|batch| { batch.receipt_ns == window.end_ns && batch.events.len() == 1 }));
    }

    #[test]
    fn source_hour_maps_to_right_closed_ceiling_cutoffs() {
        let start = 1_800_000_000_000_000_000i64;
        let window =
            RecordedHourWindow::new(start, start + RECORDED_HOUR_NS).expect("valid hour window");
        let second = crate::surveillance::SECOND_NS;
        assert!(!recorded_hour_cutoff_admitted(start, window));
        assert!(recorded_hour_cutoff_admitted(start + second, window));
        assert!(recorded_hour_cutoff_admitted(window.end_ns, window));
        assert!(!recorded_hour_cutoff_admitted(
            window.end_ns + second,
            window
        ));
    }

    #[test]
    fn recorded_window_requires_whole_seconds_and_at_most_one_hour() {
        let start = 1_800_000_000_000_000_000i64;
        assert_eq!(
            regional_cli_runtime_profile(RegionalCliProfile::Default).max_events_per_receipt,
            RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
        );
        assert_eq!(
            regional_cli_runtime_profile(RegionalCliProfile::RecordedPeakRendered)
                .max_events_per_receipt,
            MAX_EVENTS_PER_RECEIPT
        );
        assert_eq!(
            regional_cli_runtime_profile(RegionalCliProfile::RecordedHourRendered)
                .max_events_per_receipt,
            RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
        );
        assert_eq!(
            regional_cli_runtime_profile(RegionalCliProfile::RecordedHourRendered)
                .surveillance
                .tracker_timing,
            crate::surveillance::TrackerTimingProfile::ArchivedFixed10_30_120V1
        );
        assert_eq!(
            regional_cli_runtime_profile(RegionalCliProfile::Default)
                .surveillance
                .tracker_timing,
            crate::surveillance::TrackerTimingProfile::DefaultV1
        );
        assert_eq!(
            regional_cli_runtime_profile(RegionalCliProfile::RecordedPeakRendered)
                .surveillance
                .tracker_timing,
            crate::surveillance::TrackerTimingProfile::DefaultV1
        );
        let no_warmup =
            RecordedHourWindow::new(start, start + RECORDED_HOUR_NS).expect("valid hour window");
        assert!(no_warmup.warmup_start_ns.is_none());
        assert_eq!(no_warmup.replay_frame_count(), no_warmup.frame_count());
        let short = RecordedHourWindow::new(start, start + 60 * crate::surveillance::SECOND_NS)
            .expect("short render window for bounded inspection");
        assert_eq!(short.frame_count(), 60);
        assert!(RecordedHourWindow::new(start, start + RECORDED_HOUR_NS - 1).is_err());
        assert!(RecordedHourWindow::new(
            start,
            start + RECORDED_HOUR_NS + crate::surveillance::SECOND_NS
        )
        .is_err());
        assert!(RecordedHourWindow::new(start + 1, start + 1 + RECORDED_HOUR_NS).is_err());
    }

    // Mutation killed: substituting a legacy hard-coded centre for model identity.
    // REQ: OA-REG-013
    #[test]
    fn recorded_hour_centre_preserves_native_artcc_and_refuses_bad_metadata() {
        let artcc = "ZAU";
        let centre = recorded_hour_centre(artcc).expect("native three-letter ARTCC");
        let prefix = centre
            .get(..artcc.len())
            .expect("validated centre prefix width");
        let padding = centre
            .get(artcc.len()..)
            .expect("validated centre padding width");
        assert_eq!(prefix, artcc.as_bytes());
        assert!(padding.iter().all(|byte| *byte == 0));
        assert!(crate::input::is_valid_centre_code(&centre));
        assert!(recorded_hour_centre("").is_err());
        assert!(recorded_hour_centre("ZA/U").is_err());
        assert!(recorded_hour_centre("ABCDE").is_err());
    }

    // Mutation killed: hard-coding the one-hour schedule ignores caller-selected preview windows.
    #[test]
    fn short_window_consumer_emits_only_its_declared_ticks() {
        let start = 1_800_000_000_000_000_000i64;
        let window = RecordedHourWindow::new(start, start + 60 * crate::surveillance::SECOND_NS)
            .expect("short whole-second preview");
        let ticks = fill_recorded_hour_ticks(Vec::new(), window).expect("empty preview ticks");
        assert_eq!(ticks.len(), window.frame_count());
        assert_eq!(
            ticks.last().map(|batch| batch.receipt_ns),
            Some(window.end_ns)
        );
    }

    // Mutation killed: writing the full RegionalFrame debug tree into each
    // hourly frame report instead of a compact, raster-bound summary.
    // REQ: OA-REG-019
    #[test]
    fn recorded_hour_report_keeps_synthetic_raster_and_aggregate_counts_compact() {
        let mut runtime = synthetic_hour_runtime();
        let receipt_ns = 1_800_000_000_000_000_000i64;
        let batch = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events: vec![event(receipt_ns, 1)],
        };
        let frame = regional_step(&mut runtime, &batch).expect("synthetic frame");
        let pixels = regional_pixels(&runtime).expect("synthetic composed raster");
        let spec = oa_display::raster::FrameSpec {
            width: FRAME_WIDTH,
            height: FRAME_HEIGHT,
            stride: FRAME_WIDTH * 4,
        };
        let mut ppm = Vec::new();
        oa_display::ppm::write_ppm(&mut ppm, &spec, pixels).expect("synthetic PPM output");
        let raster_sha = oa_sha256::sha256(&ppm);
        let (row, _) = recorded_hour_frame_row(&frame, &batch, 0, 0, &raster_sha);
        let report = recorded_hour_compact_frame_report(&row).expect("compact frame evidence");
        let track_count = frame.surveillance.tracks.len().to_string();
        let correlated_count = frame
            .flights
            .iter()
            .filter(|flight| flight.view.is_some())
            .count()
            .to_string();
        let correlation = &frame.flight_correlation;

        assert!(report.len() <= MAX_FRAME_REPORT_BYTES);
        assert!(report.contains(&format!("tracks\t{track_count}\n")));
        assert!(report.contains(&format!("correlated_flights\t{correlated_count}\n")));
        for (name, count) in [
            (
                "available_flight_views_for_runtime_centre",
                correlation.available_flight_views_for_runtime_centre,
            ),
            (
                "positive_address_claims_for_runtime_centre",
                correlation.positive_address_claims_for_runtime_centre,
            ),
            (
                "matched_observed_tracks",
                correlation.matched_observed_tracks,
            ),
            (
                "unmatched_observed_tracks",
                correlation.unmatched_observed_tracks,
            ),
            (
                "ambiguous_observed_tracks",
                correlation.ambiguous_observed_tracks,
            ),
            (
                "refused_observed_track_lookups",
                correlation.refused_observed_track_lookups,
            ),
        ] {
            assert!(report.contains(&format!("{name}\t{count}\n")));
        }
        assert!(report.contains("targets_under_banner\t0\n"));
        let mut overflow_frame = frame.clone();
        overflow_frame.surveillance.msaw_markers =
            Some(oa_display::core::alert_markers::MarkerStats {
                omitted: 3,
                ..oa_display::core::alert_markers::MarkerStats::default()
            });
        let (overflow_row, _) = recorded_hour_frame_row(&overflow_frame, &batch, 0, 0, &raster_sha);
        let overflow_report = recorded_hour_compact_frame_report(&overflow_row)
            .expect("compact report retains the omission count");
        assert!(overflow_report.contains("msaw_markers_omitted\t3\n"));
        let mut no_safety_frame = frame;
        no_safety_frame.surveillance.safety_stats = None;
        no_safety_frame.surveillance.traffic_stats = None;
        let (missing_row, _) = recorded_hour_frame_row(&no_safety_frame, &batch, 0, 0, &raster_sha);
        let missing =
            recorded_hour_compact_frame_report(&missing_row).expect("missing safety evidence");
        assert!(missing.contains("targets_under_banner\tUNAVAILABLE\n"));
        assert!(missing.contains("full_blocks\tUNAVAILABLE\n"));
        assert!(report.contains(&oa_sha256::to_hex(&raster_sha)));
        assert!(!report.contains("flight_operations"));
        assert!(!report.contains("vertical_refusal"));
        assert!(!report.contains("step_ns"));
        assert!(!report.contains("render_ns"));
        assert_eq!(
            report,
            recorded_hour_compact_frame_report(&row).expect("repeatable compact format")
        );
    }

    // Kills omission, zeroing, or swapping of ground-cycle and classified-cutoff summary fields.
    // REQ: OA-CA-016, OA-REG-019
    #[test]
    fn recorded_hour_ground_audit_keeps_each_cycle_count_distinct() {
        let mut runtime = synthetic_hour_runtime();
        let service =
            crate::msaw_bridge::regional_msaw_synthetic_for_profile(16, RECORDED_HOUR_FRAMES)
                .expect("bounded synthetic MSAW service");
        crate::runtime::regional_attach_msaw(&mut runtime, service)
            .expect("synthetic MSAW service fits the recorded-hour profile");
        let batch = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 1_800_000_000_000_000_000,
            source_clock_regressions: 0,
            events: Vec::new(),
        };
        let mut frame = regional_step(&mut runtime, &batch).expect("synthetic empty frame");
        frame.surveillance.ca_stats.ground_excluded = 9;
        frame.surveillance.ca_stats.ground_closed = 4;
        frame
            .surveillance
            .msaw
            .as_mut()
            .and_then(|msaw| msaw.stats.as_mut())
            .expect("MSAW cycle stats are present")
            .ground_excluded = 7;
        frame.surveillance.ground_transitions_applied = 3;
        frame.surveillance.ground_transitions_stale = 2;
        frame.surveillance.ground_transitions_unmatched = 1;
        let cutoff_audit = crate::session::CutoffAudit {
            measurement_events: 5,
            clear_events: 3,
            non_applicable_phase_events: 11,
            non_applicable_phase_audit_retained: 4,
            non_applicable_phase_dropped: 7,
        };
        frame.cutoff_audit = cutoff_audit;
        let (row, current_summary) = recorded_hour_frame_row(&frame, &batch, 0, 0, &[0; 32]);
        let mut summary = RecordedHourSummary::default();
        add_hour_summary(&mut summary, current_summary);
        add_hour_summary(
            &mut summary,
            RecordedHourSummary {
                cutoff_measurement_events_peak: cutoff_audit.measurement_events / 2,
                cutoff_clear_events_peak: cutoff_audit.clear_events / 2,
                cutoff_non_applicable_phase_events_peak: cutoff_audit.non_applicable_phase_events
                    / 2,
                cutoff_non_applicable_phase_audit_retained_peak: cutoff_audit
                    .non_applicable_phase_audit_retained
                    / 2,
                cutoff_non_applicable_phase_dropped_peak: cutoff_audit.non_applicable_phase_dropped
                    / 2,
                ..RecordedHourSummary::default()
            },
        );
        assert_eq!(
            summary.cutoff_measurement_events_peak,
            cutoff_audit.measurement_events
        );
        assert_eq!(summary.cutoff_clear_events_peak, cutoff_audit.clear_events);
        assert_eq!(
            summary.cutoff_non_applicable_phase_events_peak,
            cutoff_audit.non_applicable_phase_events
        );
        assert_eq!(
            summary.cutoff_non_applicable_phase_audit_retained_peak,
            cutoff_audit.non_applicable_phase_audit_retained
        );
        assert_eq!(
            summary.cutoff_non_applicable_phase_dropped_peak,
            cutoff_audit.non_applicable_phase_dropped
        );
        let report = recorded_hour_compact_frame_report(&row).expect("ground cycle audit");
        let dropped_field = format!(
            "phase_candidates_dropped\t{}\n",
            frame.phase_candidates_dropped
        );
        for field in [
            "ca_ground_excluded\t9\n",
            "ca_ground_closed\t4\n",
            "msaw_ground_excluded\t7\n",
            "ground_transitions_applied\t3\n",
            "ground_transitions_stale\t2\n",
            "ground_transitions_unmatched\t1\n",
        ] {
            assert!(report.contains(field), "missing {field}");
        }
        assert!(report.contains(&dropped_field));
        assert!(RECORDED_HOUR_FRAME_COLUMNS.ends_with(concat!(
            "ca_ground_excluded\tca_ground_closed\tmsaw_ground_excluded\t",
            "ground_transitions_applied\t",
            "ground_transitions_stale\tground_transitions_unmatched\t",
            "phase_candidates_dropped\n"
        )));
        let mut unavailable = frame.surveillance.clone();
        unavailable.msaw = None;
        let unavailable_row =
            recorded_hour_ground_audit(String::new(), &unavailable, frame.phase_candidates_dropped);
        assert!(unavailable_row.contains("\tUNAVAILABLE\t"));
    }

    // Derivation: the frame is a real synthetic frame whose published counts are then set to known
    // values: tracker counters alt_rejected 3, jump_rejected 4, resyncs 5, numerical_refused 6,
    // capacity_refused 7 (frame change 1 each less, so 2, 3, 4, 5, 6), 9 targets off the map, CA
    // work and input shortfalls 11 and 13, 17 withheld tracks, 2 source clock regressions, 5 tracks
    // not shown over 1 live without a row, 4 dropped of which 1 alerting. Each must be a column of
    // the index row under its own header name and a line of the compact report with that value.
    // REQ: OA-REG-040, OA-REG-036
    #[test]
    fn the_index_and_compact_report_publish_every_tracker_count_and_the_track_state() {
        let mut runtime = synthetic_hour_runtime();
        let receipt_ns = 1_800_000_000_000_000_000i64;
        let batch = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 2,
            events: vec![event(receipt_ns, 1)],
        };
        let mut frame = regional_step(&mut runtime, &batch).expect("synthetic frame");
        let surveillance = &mut frame.surveillance;
        surveillance.tracker_stats = oa_track::TrackerStats {
            alt_rejected: 3,
            jump_rejected: 4,
            resyncs: 5,
            numerical_refused: 6,
            capacity_refused: 7,
            ..oa_track::TrackerStats::default()
        };
        surveillance.tracker_stats_delta = oa_track::TrackerStats {
            alt_rejected: 2,
            jump_rejected: 3,
            resyncs: 4,
            numerical_refused: 5,
            capacity_refused: 6,
            ..oa_track::TrackerStats::default()
        };
        surveillance.off_map = 9;
        surveillance.ca_work_short = 11;
        surveillance.ca_input_short = 13;
        surveillance.withheld_tracks = 17;
        surveillance.track_loss = crate::track_counts::TrackLossFrame {
            tracks_not_shown: 5,
            basis: crate::track_counts::NotShownBasis::Events,
            live_without_row: 1,
            tracks_dropped: 4,
            alerting_track_dropped: 1,
            alert_track_lost: Vec::new(),
        };
        let (row, summary) = recorded_hour_frame_row(&frame, &batch, 0, 0, &[0; 32]);
        let header = recorded_hour_frame_columns();
        let names: Vec<&str> = header.trim_end().split('\t').collect();
        let values: Vec<&str> = row.trim_end().split('\t').collect();
        assert_eq!(names.len(), values.len(), "every column has a value");
        let value_of = |name: &str| {
            let at = names.iter().position(|n| *n == name).expect(name);
            *values.get(at).expect("value")
        };
        for (name, expected) in [
            ("alt_rejected", "3"),
            ("jump_rejected", "4"),
            ("resyncs", "5"),
            ("numerical_refused", "6"),
            ("capacity_refused", "7"),
            ("alt_rejected_delta", "2"),
            ("capacity_refused_delta", "6"),
            ("off_map", "9"),
            ("ca_work_short", "11"),
            ("ca_input_short", "13"),
            ("withheld_tracks", "17"),
            ("source_clock_regressions", "2"),
            ("tracks_not_shown", "5"),
            ("tracks_not_shown_basis", "EVENTS"),
            ("live_without_row", "1"),
            ("tracks_dropped", "4"),
            ("alerting_track_dropped", "1"),
            ("track_product", "AVAILABLE"),
            ("surveillance_withheld", "0"),
        ] {
            assert_eq!(value_of(name), expected, "{name}");
        }
        assert!(
            ["LIVE", "NO_MESSAGE_SEEN"].contains(&value_of("track_feed_state"))
                || value_of("track_feed_state").starts_with("SLOW")
                || value_of("track_feed_state").starts_with("LOST"),
            "the TRACK feed state is published"
        );
        let report = recorded_hour_compact_frame_report(&row).expect("compact report");
        for name in recorded_hour_extra_names() {
            assert!(
                report.contains(&format!("{name}\t{}\n", value_of(&name))),
                "compact report lacks {name}"
            );
        }
        assert!(report.len() <= MAX_FRAME_REPORT_BYTES);
        // The hour summary carries the run totals and the newest cumulative counters.
        let mut total = RecordedHourSummary::default();
        add_hour_summary(&mut total, summary);
        add_hour_summary(&mut total, RecordedHourSummary::default());
        assert_eq!(total.tracks_not_shown_total, 5);
        assert_eq!(total.alerting_track_dropped_total, 1);
        assert_eq!(total.source_clock_regressions_total, 2);
    }

    // Mutation killed: a source-only cutoff skips its scheduled hour tick and loses its audit
    // maximum when the runtime's last-cutoff summary is replaced by the empty tick.
    // REQ: OA-REG-019
    #[test]
    fn recorded_hour_source_only_cutoff_preserves_tick_and_audit_peak() -> Result<(), String> {
        let start = 1_800_000_000_000_000_000_i64;
        let tick_ns = start + crate::surveillance::SECOND_NS;
        let window = RecordedHourWindow::new(start, tick_ns)?;
        let output_id = WARMUP_OUTPUT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let output =
            std::env::temp_dir().join(format!("oa-hour-audit-{}-{output_id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&output);
        std::fs::create_dir(&output)
            .map_err(|error| format!("create temporary hour output: {error}"))?;
        let mut runtime = synthetic_hour_runtime();
        let baseline = regional_step(&mut runtime, &empty_receipt_batch(start))
            .map_err(|error| format!("baseline tick: {error}"))?;
        let batch = ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: tick_ns,
            source_clock_regressions: 0,
            events: vec![NormalizedEvent {
                receipt_ns: tick_ns,
                input_receipt_ns: tick_ns,
                source_ns: tick_ns,
                sequence: 1,
                source_message_id: None,
                source: crate::input::SourceKind::Surveillance,
                identity: crate::input::Identity {
                    flight_gufi: 0,
                    aircraft_address: 0x00ab_cdef,
                },
                centre: *b"ZAU1",
                kind: crate::input::EventKind::GroundUnknown,
            }],
        };
        let source_rows = u64::try_from(batch.events.len())
            .map_err(|error| format!("bounded source row count: {error}"))?;
        let mut context = SessionFrameContext {
            runtime: &mut runtime,
            batches: SessionBatchSource::Legacy(Vec::new().into_iter()),
            performance_data: None,
            output: &output,
            options: RegionalSessionOptions {
                profile: RegionalCliProfile::RecordedHourRendered,
                recorded_hour: Some(window),
                review_view: None,
                display: Default::default(),
                route_conform: None,
                crda: None,
                mci: None,
                code_bank: None,
                sua: None,
                wake: None,
                separation: None,
            },
            manifest: String::new(),
            frame_count: window.frame_count(),
            admitted_event_total: source_rows,
            hour_rows: Some(String::new()),
            hour_summary: RecordedHourSummary::default(),
            processed_frames: 0,
            processed_warmup_frames: 0,
            radar: None,
            radar_markers: Vec::new(),
            fusion_feed: None,
            weather: None,
            log: None,
        };
        let frame = run_session_cutoff(&mut context, &batch)?
            .ok_or("recorded-hour source-only cutoff did not retain its scheduled tick")?;
        assert_eq!(frame.sequence, baseline.sequence + 1);
        assert!(frame
            .input
            .source_events
            .iter()
            .all(|count| *count == u16::default()));
        assert_eq!(
            frame.input.input_events,
            frame.input.source_events.iter().copied().sum()
        );
        assert_eq!(
            context.hour_summary.cutoff_non_applicable_phase_events_peak,
            source_rows
        );
        let expected_measurement_events = u64::try_from(
            batch
                .events
                .iter()
                .filter(|event| matches!(event.kind, crate::input::EventKind::Position { .. }))
                .count(),
        )
        .map_err(|error| format!("bounded measurement count: {error}"))?;
        assert_eq!(
            context.hour_summary.cutoff_measurement_events_peak,
            expected_measurement_events
        );
        assert_eq!(context.hour_summary.cutoff_clear_events_peak, 0);
        assert_eq!(
            context
                .hour_summary
                .cutoff_non_applicable_phase_audit_retained_peak,
            source_rows.min(
                u64::try_from(RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
                    .map_err(|error| format!("cutoff budget: {error}"))?
            )
        );
        assert_eq!(
            context
                .hour_summary
                .cutoff_non_applicable_phase_dropped_peak,
            source_rows.saturating_sub(
                context
                    .hour_summary
                    .cutoff_non_applicable_phase_audit_retained_peak
            )
        );
        context.processed_frames = context
            .processed_frames
            .checked_add(1)
            .ok_or("test frame count overflow")?;
        write_recorded_hour_outputs(&mut context)?;
        let report = std::fs::read_to_string(output.join("hour-summary.tsv"))
            .map_err(|error| format!("read temporary hour summary: {error}"))?;
        for (field, expected) in [
            (
                "cutoff_measurement_events_peak",
                expected_measurement_events,
            ),
            ("cutoff_clear_events_peak", u64::default()),
            ("cutoff_non_applicable_phase_events_peak", source_rows),
            (
                "cutoff_non_applicable_phase_audit_retained_peak",
                context
                    .hour_summary
                    .cutoff_non_applicable_phase_audit_retained_peak,
            ),
            (
                "cutoff_non_applicable_phase_dropped_peak",
                context
                    .hour_summary
                    .cutoff_non_applicable_phase_dropped_peak,
            ),
        ] {
            let expected_line = format!("{field}\t{expected}");
            assert!(report.lines().any(|line| line == expected_line.as_str()));
        }
        assert!(context
            .manifest
            .contains("hour_summary\thour-summary.tsv\t"));
        std::fs::remove_dir_all(output)
            .map_err(|error| format!("remove temporary hour output: {error}"))?;
        Ok(())
    }

    // Mutation killed: retaining all parsed receipt groups or shifting an
    // event across its receipt cutoff while streaming hour frames.
    // REQ: OA-REG-019
    #[test]
    fn recorded_hour_stream_matches_materialized_schedule_and_frames() {
        let start = 1_800_000_000_000_000_000i64;
        let window = RecordedHourWindow::new(start, start + 6 * crate::surveillance::SECOND_NS)
            .expect("short aligned replay");
        let events = [
            event(start + crate::surveillance::SECOND_NS, 1),
            event(start + 4 * crate::surveillance::SECOND_NS, 2),
            event(window.end_ns, 3),
        ];
        let input = crate::recordings::serialize_recorded_events(&events)
            .expect("synthetic normalized input");
        let groups = events
            .iter()
            .cloned()
            .map(|event| ReceiptBatch {
                route_text: Default::default(),
                receipt_ns: event.receipt_ns,
                source_clock_regressions: 0,
                events: vec![event],
            })
            .collect();
        let reference =
            fill_recorded_hour_ticks(groups, window).expect("materialized reference schedule");
        let mut stream = RecordedHourTickStream::new(
            &input,
            window,
            regional_cli_runtime_profile(RegionalCliProfile::RecordedHourRendered).max_total_events,
            CutoffBudget::for_profile(RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
                .expect("recorded-hour cutoff budget"),
        )
        .expect("stream cursor");
        let mut streamed = Vec::new();
        while let Some(batch) = stream.next_batch().expect("stream next frame") {
            streamed.push(batch);
        }
        assert_eq!(streamed, reference);
        assert!(streamed.iter().any(|batch| batch.events.is_empty()));

        let mut expected_runtime = synthetic_hour_runtime();
        let mut streamed_runtime = synthetic_hour_runtime();
        let expected_frames = reference
            .iter()
            .map(|batch| regional_step(&mut expected_runtime, batch).expect("reference frame"))
            .collect::<Vec<_>>();
        let streamed_frames = streamed
            .iter()
            .map(|batch| regional_step(&mut streamed_runtime, batch).expect("streamed frame"))
            .collect::<Vec<_>>();
        assert_eq!(streamed_frames, expected_frames);
    }

    // Mutation killed: skipping warmup plan/IDENTITY blocks matches; exporting warmup ticks leaks frames.
    // REQ: OA-REG-019
    #[test]
    fn explicit_warmup_plan_survives_to_display_join_without_exporting_warmup_ticks() {
        let display_start = 1_800_000_000_000_000_000i64;
        let second = crate::surveillance::SECOND_NS;
        let warmup_start = display_start - 2 * second;
        let window = RecordedHourWindow::new_with_warmup(
            display_start,
            display_start + 3 * second,
            Some(warmup_start),
        )
        .expect("synthetic warmup interval");
        let (gufi, address) = (0x123_u128, 0xabc123);
        let plan_receipt = display_start - second;
        let plan_events = [
            flight_event(
                plan_receipt,
                1,
                1,
                gufi,
                address,
                EventFlightOperation::SetPlan {
                    plan_id: *b"PLAN00000001",
                    status: oa_flight::ST_ACTIVE,
                },
            ),
            flight_event(
                plan_receipt,
                2,
                1,
                gufi,
                address,
                EventFlightOperation::SetAddress,
            ),
            flight_event(
                plan_receipt,
                3,
                2,
                gufi,
                address,
                EventFlightOperation::SetIdentity {
                    callsign: *b"N123AB\0\0",
                    departure: *b"KORD\0\0\0\0\0\0\0\0",
                    arrival: *b"KDEN\0\0\0\0\0\0\0\0",
                },
            ),
            NormalizedEvent {
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                ..event_with_callsign(display_start + second, 1, Some(*b"N123AB\0\0"))
            },
            NormalizedEvent {
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                ..event_with_callsign(display_start + 2 * second, 2, Some(*b"N123AB\0\0"))
            },
            NormalizedEvent {
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                ..event_with_callsign(display_start + 3 * second, 3, Some(*b"N123AB\0\0"))
            },
        ];
        let input = crate::recordings::serialize_recorded_events(&plan_events)
            .expect("synthetic warmup and display events");
        let counts = validate_recorded_hour_input(
            &input,
            window,
            regional_cli_runtime_profile(RegionalCliProfile::RecordedHourRendered).max_total_events,
            CutoffBudget::for_profile(RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
                .expect("recorded-hour cutoff budget"),
            &mut crate::operator::SetAsideRows::default(),
        )
        .expect("full warmup and display preflight");
        let expected_warmup_events = plan_events
            .iter()
            .filter(|event| event.receipt_ns <= display_start)
            .count() as u64;
        let expected_display_events = plan_events
            .iter()
            .filter(|event| event.receipt_ns > display_start)
            .count() as u64;
        assert_eq!(counts.warmup_events, expected_warmup_events);
        assert_eq!(counts.display_events, expected_display_events);
        let settings = recorded_hour_window_settings(window, counts);
        assert!(settings.contains(&format!(
            "warmup_receipt_start_ns_exclusive\t{warmup_start}\n"
        )));
        assert!(settings.contains(&format!(
            "warmup_admitted_events\t{}\n",
            counts.warmup_events
        )));
        assert!(settings.contains(&format!(
            "display_admitted_events\t{}\n",
            counts.display_events
        )));

        let mut runtime = synthetic_warmup_runtime(window);
        let mut stream = RecordedHourTickStream::new(
            &input,
            window,
            DEFAULT_REGIONAL_RUN_PROFILE.max_total_events,
            CutoffBudget::for_profile(RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
                .expect("recorded-hour cutoff budget"),
        )
        .expect("bounded warmup stream");
        let mut warmup_frames = 0usize;
        let mut display_frames = Vec::new();
        while let Some(batch) = stream.next_batch().expect("stream next frame") {
            let frame = regional_step(&mut runtime, &batch).expect("runtime warmup/display step");
            if recorded_hour_batch_is_display(window, &batch) {
                display_frames.push(frame);
            } else {
                warmup_frames = warmup_frames
                    .checked_add(1)
                    .expect("bounded warmup tick count");
            }
        }
        assert_eq!(warmup_frames, window.warmup_frame_count());
        assert_eq!(display_frames.len(), window.frame_count());
        assert_eq!(
            display_frames.len(),
            ((window.end_ns - window.start_ns) / second) as usize
        );
        assert!(display_frames
            .iter()
            .all(|frame| { frame.sequence > window.warmup_frame_count() as u64 }));
        assert!(display_frames
            .iter()
            .any(|frame| { frame.flight_correlation.matched_observed_tracks > 0 }));
    }

    // Mutation killed: trusting a caller-mutated warmup window at the public boundary.
    // REQ: OA-REG-019
    #[test]
    fn session_consumer_refuses_mutated_warmup_before_writing_output() {
        let start = 1_800_000_000_000_000_000i64;
        let mut window = RecordedHourWindow::new(start, start + crate::surveillance::SECOND_NS)
            .expect("valid initial display window");
        window.warmup_start_ns = Some(start - 601 * crate::surveillance::SECOND_NS);
        let output = std::env::temp_dir().join(format!(
            "oa-regional-invalid-window-{}-{}",
            std::process::id(),
            WARMUP_OUTPUT_TEST_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let error = run_session_with_options_and_quarantine_release(
            b"OA-RS\t1\n",
            &output,
            &ModelSource::Synthetic,
            &MsawSource::Disabled,
            None,
            RegionalSessionOptions {
                profile: RegionalCliProfile::RecordedHourRendered,
                recorded_hour: Some(window),
                review_view: None,
                display: Default::default(),
                route_conform: None,
                crda: None,
                mci: None,
                code_bank: None,
                sua: None,
                wake: None,
                separation: None,
            },
            None,
        )
        .expect_err("a modified window must be revalidated before any output");
        assert_eq!(
            error,
            "recorded-hour warmup must be whole-second and within ten minutes"
        );
        assert!(!output.exists());
    }

    // Mutation killed: using an arbitrary camera center instead of the selected
    // KORD/ORD airport row from the loaded public adaptation model.
    // REQ: OA-REG-019
    #[test]
    fn ord_review_preset_uses_model_airport_geometry_and_refuses_missing_or_ambiguous_points() {
        let mut model = crate::cli::synthetic_model().expect("public synthetic model");
        model.meta.artcc = "ZAU".into();
        let expected_overview = SurveillanceConfig {
            centre_lat_e7: 410_000_000,
            centre_lon_e7: -870_000_000,
            range_nm: 180.0,
        };
        let overview = resolve_regional_review_view(&model, RegionalReviewView::ZauOverview)
            .expect("ZAU overview preset");
        assert_eq!(overview, expected_overview);
        let expected_coordinates =
            append_review_airport(&mut model, "KORD", "ORD").expect("synthetic airport point");
        let config = resolve_regional_review_view(&model, RegionalReviewView::OrdCentered)
            .expect("ORD preset resolves from model point");
        assert_eq!(
            (config.centre_lat_e7, config.centre_lon_e7),
            expected_coordinates
        );
        let expected_range_nm = 60.0;
        assert_eq!(config.range_nm, expected_range_nm);

        let mut missing = crate::cli::synthetic_model().expect("public synthetic model");
        missing.meta.artcc = "ZAU".into();
        assert!(resolve_regional_review_view(&missing, RegionalReviewView::OrdCentered).is_err());

        let mut wrong_kind = crate::cli::synthetic_model().expect("public synthetic model");
        wrong_kind.meta.artcc = "ZAU".into();
        append_review_airport(&mut wrong_kind, "KORD", "ORD")
            .expect("synthetic airport-identity fixture");
        *wrong_kind
            .points
            .kind
            .get_mut(2)
            .expect("appended model point") = model::point_kind::FIX;
        assert!(
            resolve_regional_review_view(&wrong_kind, RegionalReviewView::OrdCentered).is_err()
        );

        append_review_airport(&mut model, "ORD", "KORD").expect("second synthetic airport point");
        assert!(resolve_regional_review_view(&model, RegionalReviewView::OrdCentered).is_err());
    }

    // Mutation killed: leaving the default ZAU review's optional map layers enabled, or applying
    // that reduced selection to the detailed and ORD presets.
    // REQ: OA-REG-019
    #[test]
    fn regional_review_presets_select_and_persist_map_detail() {
        let source = ModelSource::Synthetic;
        let safety = MsawSource::Disabled;
        let output = Path::new("synthetic-review-output");
        let profile = RegionalCliProfile::Default;
        let layers = |view| {
            let request = SessionRequest {
                bytes: b"",
                lines: b"",
                output,
                source: &source,
                safety: &safety,
                performance: None,
                options: RegionalSessionOptions {
                    profile,
                    recorded_hour: None,
                    review_view: Some(view),
                    display: Default::default(),
                    route_conform: None,
                    crda: None,
                    mci: None,
                    code_bank: None,
                    sua: None,
                    wake: None,
                    separation: None,
                },
                quarantine_release: None,
                radar: None,
                input_log: None,
                weather: None,
            };
            let (_, selected) = session_profile_and_config(&request);
            selected.surveillance
        };
        let overview = layers(RegionalReviewView::ZauOverview);
        assert_eq!(
            oa_display::core::scene::layers_flags(&overview.map_layers),
            [true, true, false, false, false, true, false, true, false]
        );
        assert!(overview.ifr_airports_only);
        let mut synthetic = synthetic_model().expect("public synthetic adaptation");
        synthetic.meta.artcc = "ZAU".into();
        let overview_config =
            resolve_regional_review_view(&synthetic, RegionalReviewView::ZauOverview)
                .expect("ZAU overview view");
        let mut overview_run_profile = regional_cli_runtime_profile(profile);
        overview_run_profile.surveillance.map_layers = overview.map_layers;
        overview_run_profile.surveillance.ifr_airports_only = overview.ifr_airports_only;
        let overview_settings = review_view_settings(
            Some(RegionalReviewView::ZauOverview),
            overview_config,
            overview_run_profile,
        );
        assert!(overview_settings.contains("map_detail\tBOUNDARIES_IFR_AIRPORTS\n"));
        assert!(overview_settings
            .contains("map_layers\town-boundary,neighbour-boundaries,airports,labels\n"));
        assert!(overview_settings.contains("runway_detail_max_nm\t0\n"));

        let detailed = layers(RegionalReviewView::ZauDetailed);
        assert!(detailed.fixes_to_view_range);
        assert_eq!(
            oa_display::core::scene::layers_flags(&detailed.map_layers),
            oa_display::core::scene::layers_flags(&oa_display::core::scene::layers_all())
        );
        assert!(!detailed.ifr_airports_only);
        let mut detailed_run_profile = regional_cli_runtime_profile(profile);
        detailed_run_profile.surveillance.map_layers = detailed.map_layers;
        detailed_run_profile.surveillance.ifr_airports_only = detailed.ifr_airports_only;
        detailed_run_profile.surveillance.fixes_to_view_range = detailed.fixes_to_view_range;
        let detailed_settings = review_view_settings(
            Some(RegionalReviewView::ZauDetailed),
            resolve_regional_review_view(&synthetic, RegionalReviewView::ZauDetailed)
                .expect("ZAU detailed view"),
            detailed_run_profile,
        );
        assert!(detailed_settings.contains("map_detail\tALL_EXISTING_LAYERS\n"));
        assert!(detailed_settings.contains("fix_max_nm\t180\n"));
        let ord = layers(RegionalReviewView::OrdCentered);
        assert_eq!(
            oa_display::core::scene::layers_flags(&ord.map_layers),
            oa_display::core::scene::layers_flags(&oa_display::core::scene::layers_all())
        );
        assert!(!ord.ifr_airports_only);
        assert!(!ord.fixes_to_view_range);
    }

    // Mutation killed: publishing pixels at legacy resolution for an explicit
    // high-resolution review preset.
    // REQ: OA-REG-019
    #[test]
    fn ord_review_consumer_renders_profile_dimensions_and_reports_model_geometry() {
        let mut model = crate::cli::synthetic_model().expect("public synthetic model");
        model.meta.artcc = "ZAU".into();
        let (centre_lat_e7, centre_lon_e7) =
            append_review_airport(&mut model, "KORD", "ORD").expect("synthetic airport point");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("synthetic snapshot");
        let test_id = REVIEW_OUTPUT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let snapshot_path = std::env::temp_dir().join(format!(
            "oa-regional-review-snapshot-{}-{test_id}.bin",
            std::process::id()
        ));
        let output = std::env::temp_dir().join(format!(
            "oa-regional-review-output-{}-{test_id}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&snapshot_path);
        let _ = std::fs::remove_dir_all(&output);
        std::fs::write(&snapshot_path, snapshot).expect("write synthetic model fixture");
        let input =
            crate::recordings::serialize_recorded_events(&[event(1_800_000_000_000_000_000, 1)])
                .expect("synthetic normalized input");

        run_session_with_options_and_quarantine_release(
            input.as_bytes(),
            &output,
            &ModelSource::Snapshot(snapshot_path.clone()),
            &MsawSource::Disabled,
            None,
            RegionalSessionOptions {
                profile: RegionalCliProfile::Default,
                recorded_hour: None,
                review_view: Some(RegionalReviewView::OrdCentered),
                display: Default::default(),
                route_conform: None,
                crda: None,
                mci: None,
                code_bank: None,
                sua: None,
                wake: None,
                separation: None,
            },
            None,
        )
        .expect("review preset uses loaded model geometry");

        let image =
            std::fs::read(output.join("frame-0001.ppm")).expect("rendered high-resolution PPM");
        let expected_dimensions = (1_600_u32, 1_200_u32);
        let expected_header = format!(
            "P6\n{} {}\n255\n",
            expected_dimensions.0, expected_dimensions.1
        );
        assert!(image.starts_with(expected_header.as_bytes()));
        let settings =
            std::fs::read_to_string(output.join("settings.tsv")).expect("review settings");
        assert!(settings.contains(&format!(
            "review_view\t{}\n",
            RegionalReviewView::OrdCentered.id()
        )));
        assert!(settings.contains(&format!("centre_lat_e7\t{centre_lat_e7}\n")));
        assert!(settings.contains(&format!("centre_lon_e7\t{centre_lon_e7}\n")));
        let expected_range_nm = 60.0;
        assert!(settings.contains(&format!("range_nm\t{expected_range_nm}\n")));
        assert!(settings.contains(&format!("frame_width\t{}\n", expected_dimensions.0)));
        assert!(settings.contains(&format!("frame_height\t{}\n", expected_dimensions.1)));
        std::fs::remove_dir_all(output).expect("remove synthetic review output");
        std::fs::remove_file(snapshot_path).expect("remove synthetic snapshot fixture");
    }

    /// The options of a rendered recorded hour with no optional config.
    fn rendered_hour_options(window: RecordedHourWindow) -> RegionalSessionOptions {
        RegionalSessionOptions {
            profile: RegionalCliProfile::RecordedHourRendered,
            recorded_hour: Some(window),
            review_view: None,
            display: Default::default(),
            route_conform: None,
            crda: None,
            mci: None,
            code_bank: None,
            sua: None,
            wake: None,
            separation: None,
        }
    }

    // Mutation killed: rejecting the warmup frame capacity at runtime startup
    // or publishing warmup ticks as recorded-hour output.
    // REQ: OA-REG-019, OA-REG-062
    #[test]
    fn warmup_run_session_starts_with_expanded_capacity_and_exports_display_window_only() {
        let display_start = 1_800_000_000_000_000_000i64;
        let second = crate::surveillance::SECOND_NS;
        let window = RecordedHourWindow::new_with_warmup(
            display_start,
            display_start + 3 * second,
            Some(display_start - 2 * second),
        )
        .expect("synthetic warmup interval");
        let gufi = 0x456_u128;
        let address = 0xdef456;
        let plan_receipt = display_start - second;
        let events = [
            flight_event(
                plan_receipt,
                1,
                1,
                gufi,
                address,
                EventFlightOperation::SetPlan {
                    plan_id: *b"PLAN00000002",
                    status: oa_flight::ST_ACTIVE,
                },
            ),
            flight_event(
                plan_receipt,
                2,
                1,
                gufi,
                address,
                EventFlightOperation::SetAddress,
            ),
            NormalizedEvent {
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                ..event(display_start + second, 1)
            },
            NormalizedEvent {
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                ..event(display_start + 2 * second, 2)
            },
            NormalizedEvent {
                identity: Identity {
                    flight_gufi: 0,
                    aircraft_address: address,
                },
                ..event(display_start + 3 * second, 3)
            },
        ];
        let input = crate::recordings::serialize_recorded_events(&events)
            .expect("synthetic normalized warmup input");
        let output = std::env::temp_dir().join(format!(
            "oa-regional-warmup-output-{}-{}",
            std::process::id(),
            WARMUP_OUTPUT_TEST_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&output);

        run_session_with_options_and_quarantine_release(
            input.as_bytes(),
            &output,
            &ModelSource::Synthetic,
            &MsawSource::Disabled,
            None,
            rendered_hour_options(window),
            None,
        )
        .expect("recorded-hour consumer accepts bounded warmup capacity");

        let index = std::fs::read_to_string(output.join("frame-index.tsv"))
            .expect("published display frame index");
        assert_eq!(index.lines().skip(2).count(), window.frame_count());
        // The index header names the tracker counts and the track state, and every row has a
        // value for each column.
        let header = index.lines().nth(1).expect("index header");
        for name in [
            "capacity_refused_delta",
            "tracks_not_shown",
            "off_map",
            "track_feed_state",
        ] {
            assert!(header.split('\t').any(|column| column == name), "{name}");
        }
        for row in index.lines().skip(2) {
            assert_eq!(row.split('\t').count(), header.split('\t').count());
        }
        let summary = std::fs::read_to_string(output.join("hour-summary.tsv"))
            .expect("published hour summary");
        assert!(summary.contains("tracks_not_shown_total\t0\n"));
        assert!(summary.contains("tracker_final_capacity_refused\t0\n"));
        // The onset measurement is published beside the frame index and bound by the manifest.
        for name in [
            "ca_onset_alerts",
            "ca_onset_overflow_observations",
            "ca_onset_confirm_0s_alerts",
            "ca_onset_confirm_24s_loss_late",
        ] {
            assert!(summary.lines().any(|line| line.starts_with(name)), "{name}");
        }
        let onsets = std::fs::read_to_string(output.join("ca_onsets.tsv"))
            .expect("published CA onset records");
        assert!(onsets.starts_with("OA_REGIONAL_CA_ONSETS\t1\naddr_a\taddr_b\t"));
        let manifest =
            std::fs::read_to_string(output.join("manifest.tsv")).expect("published manifest");
        assert!(manifest.contains(&format!(
            "ca_onsets\tca_onsets.tsv\t{}\n",
            oa_sha256::to_hex(&oa_sha256::sha256(onsets.as_bytes()))
        )));
        for sequence in 1..=window.warmup_frame_count() {
            for extension in ["ppm", "txt"] {
                let name = format!("frame-{sequence:04}.{extension}");
                assert!(!output.join(name).exists());
            }
        }
        let settings = std::fs::read_to_string(output.join("settings.tsv"))
            .expect("published replay window settings");
        let warmup_events = events
            .iter()
            .filter(|event| event.receipt_ns <= window.start_ns)
            .count();
        let display_events = events
            .iter()
            .filter(|event| event.receipt_ns > window.start_ns)
            .count();
        assert!(settings.contains(&format!("warmup_ticks\t{}\n", window.warmup_frame_count())));
        assert!(settings.contains(&format!("display_ticks\t{}\n", window.frame_count())));
        assert!(settings.contains(&format!("warmup_admitted_events\t{warmup_events}\n")));
        assert!(settings.contains(&format!("display_admitted_events\t{display_events}\n")));
        assert!(settings.contains(&format!(
            "tracker_expected_interval_ns\t{}\n",
            crate::surveillance::RECORDED_HOUR_EXPECTED_INTERVAL_NS
        )));
        assert!(settings.contains(&format!(
            "tracker_init_interval_ns\t{}\n",
            crate::surveillance::RECORDED_HOUR_INIT_INTERVAL_NS
        )));
        assert!(settings.contains(&format!(
            "tracker_drop_after_ns\t{}\n",
            crate::surveillance::RECORDED_HOUR_DROP_AFTER_NS
        )));
        std::fs::remove_dir_all(output).expect("remove synthetic output tree");
    }

    const BAD_LINE_START: i64 = 1_800_000_000_000_000_000;

    fn bad_line_window() -> RecordedHourWindow {
        let end = BAD_LINE_START + 6 * crate::surveillance::SECOND_NS;
        RecordedHourWindow::new(BAD_LINE_START, end).expect("short aligned replay")
    }

    /// Five good rows at seconds 1, 2, 4, 5 and 6 of the window, as the lines of one input.
    fn bad_line_good_rows() -> Vec<String> {
        let second = crate::surveillance::SECOND_NS;
        let events = [1, 2, 4, 5, 6]
            .iter()
            .zip(1u64..)
            .map(|(&at, sequence)| event(BAD_LINE_START + at * second, sequence))
            .collect::<Vec<_>>();
        let text = crate::recordings::serialize_recorded_events(&events).expect("good rows");
        text.lines().skip(1).map(str::to_owned).collect()
    }

    /// The input with `bad` inserted before good row `at` (`rows.len()` for after the last).
    fn bad_line_input(rows: &[String], bad: Option<(&str, usize)>) -> String {
        let mut text = String::from("OA-RS\t1\n");
        for (index, row) in rows.iter().enumerate() {
            if let Some((line, at)) = bad {
                if at == index {
                    text.push_str(line);
                    text.push('\n');
                }
            }
            text.push_str(row);
            text.push('\n');
        }
        if let Some((line, at)) = bad {
            if at == rows.len() {
                text.push_str(line);
                text.push('\n');
            }
        }
        text
    }

    /// Preflights then streams `text`: the set-aside rows and every frame of the stream.
    fn bad_line_run(
        text: &str,
    ) -> Result<(crate::operator::SetAsideRows, Vec<ReceiptBatch>), String> {
        let window = bad_line_window();
        let max_events =
            regional_cli_runtime_profile(RegionalCliProfile::RecordedHourRendered).max_total_events;
        let budget = CutoffBudget::for_profile(RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
            .expect("recorded-hour cutoff budget");
        let mut aside = crate::operator::SetAsideRows::default();
        validate_recorded_hour_input(text, window, max_events, budget, &mut aside)?;
        let mut stream = RecordedHourTickStream::new(text, window, max_events, budget)?;
        let mut frames = Vec::new();
        while let Some(batch) = stream.next_batch()? {
            frames.push(batch);
        }
        Ok((aside, frames))
    }

    // Mutation killed: stopping the recorded-hour read at a row that does not parse, losing or
    // double counting it, keeping the wrong line number, or letting its absence change a frame.
    // REQ: OA-REG-072
    #[test]
    fn a_bad_row_in_a_recorded_hour_is_set_aside_by_line_and_every_frame_is_alike() {
        use crate::input::InputError;
        let rows = bad_line_good_rows();
        let (clean_aside, clean_frames) =
            bad_line_run(&bad_line_input(&rows, None)).expect("clean input");
        assert!(clean_aside.rows.is_empty() && clean_aside.unlisted == 0);
        assert_eq!(clean_frames.len(), 6);
        let first_row = rows.first().expect("first good row").clone();
        let wrong_number = first_row.replacen("\t", "\tx\t", 1);
        let faults: [(String, InputError); 4] = [
            ("v1\t1".to_owned(), InputError::BadFieldCount),
            (wrong_number, InputError::InvalidInteger),
            (first_row.replacen("v1", "v9", 1), InputError::BadVersion),
            (
                "x".repeat(crate::input::MAX_EVENT_LINE_BYTES + 1),
                InputError::RowTooLong,
            ),
        ];
        for (fault, expected) in &faults {
            assert_eq!(
                &crate::input::parse_event_line(fault).expect_err("a fault"),
                expected
            );
            // First line (before row 0), middle (before row 2), last line (after row 4).
            for at in [0, 2, rows.len()] {
                let (aside, frames) = bad_line_run(&bad_line_input(&rows, Some((fault, at))))
                    .expect("the run goes on");
                let line = (at + 2) as u64;
                assert_eq!(aside.unlisted, 0);
                // Shown on the frame of the good row before it (the first frame when none).
                let frame_of_before = [0, 0, 1, 3, 4, 5].get(at).copied().expect("position");
                let [(row, closed)] = aside.rows.as_slice() else {
                    panic!("exactly one row set aside");
                };
                assert_eq!(
                    (row.line, row.kind, *closed),
                    (line, *expected, frame_of_before)
                );
                assert_eq!(frames, clean_frames);
            }
        }
    }

    // Mutation killed: the listed bound off by one, or a row past it dropped instead of counted.
    // REQ: OA-REG-072
    #[test]
    fn set_aside_rows_in_a_recorded_hour_stop_listing_at_the_bound_and_are_counted_beyond_it() {
        let rows = bad_line_good_rows();
        let (_, clean_frames) = bad_line_run(&bad_line_input(&rows, None)).expect("clean input");
        let bound = crate::runtime::MAX_REJECTED_ROWS;
        for bad in [bound - 1, bound, bound + 1, bound + 2] {
            let mut text = bad_line_input(rows.get(..2).expect("head"), None);
            for _ in 0..bad {
                text.push_str("bad\n");
            }
            text.push_str(
                bad_line_input(rows.get(2..).expect("tail"), None)
                    .get("OA-RS\t1\n".len()..)
                    .expect("tail rows"),
            );
            let (aside, frames) = bad_line_run(&text).expect("the run goes on");
            assert_eq!(aside.rows.len(), bad.min(bound));
            assert_eq!(aside.unlisted, (bad - bad.min(bound)) as u64);
            let lines: Vec<u64> = aside.rows.iter().map(|(row, _)| row.line).collect();
            assert_eq!(lines, (4..4 + bad.min(bound) as u64).collect::<Vec<_>>());
            assert_eq!(frames, clean_frames);
        }
    }

    // Mutation killed: setting aside a row that breaks the log's own time guard.
    // REQ: OA-REG-072
    #[test]
    fn a_sealed_or_source_after_receipt_row_in_a_recorded_hour_still_stops_the_run() {
        let rows = bad_line_good_rows();
        // Source time one second after the receipt, in the fields the row carries them.
        let second = crate::surveillance::SECOND_NS;
        let receipt = BAD_LINE_START + 2 * second;
        let late = rows.get(1).expect("second row").replace(
            &format!("\t{}\t{}\t", receipt, receipt),
            &format!("\t{}\t{}\t", receipt, receipt + second),
        );
        assert_ne!(Some(&late), rows.get(1));
        let err = bad_line_run(&bad_line_input(&rows, Some((&late, 2)))).expect_err("stops");
        assert!(err.contains("SourceAfterReceipt"), "{err}");
    }
}

#[cfg(test)]
mod recording_log_tests {
    #![allow(clippy::unwrap_used)]

    // Derivation: a run over a recording has nobody at its picture, so its log waits for the disk.
    // REQ: OA-REG-115
    #[test]
    fn the_log_of_a_run_over_a_recording_waits_for_the_disk() {
        let path = std::env::temp_dir().join(format!("oa-recording-log-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let log = super::recording_log(&path, [0; 32]).unwrap();
        assert_eq!(log.pacing(), Some(crate::durable_sync::Pacing::Unpaced));
        let _ = log.finish();
        for file in [crate::input_log_file::evidence_path(&path), path] {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod ca_settings_text_tests {
    use super::ca_settings_text;
    use crate::surveillance::{CaRunSettings, CaSource};

    // REQ: OA-REG-020
    #[test]
    fn run_settings_show_the_ca_values_that_ran_and_where_they_came_from() {
        let development = CaRunSettings {
            source: CaSource::Development,
            default_h_m: 1300.0,
            default_v_ft: 300.0,
            look_ahead_ns: 120_000_000_000,
            preset_sha256: None,
        };
        // 1300.0 prints as 1300, so the development text keeps the historical three lines and
        // adds only the source line.
        assert_eq!(
            ca_settings_text(&development),
            "CA_h_m\t1300\nCA_v_ft\t300\nCA_lookahead_ns\t120000000000\nCA_source\tdevelopment\n"
        );
        // A preset of 3 NM = 5556 m and 1000 ft; digest bytes 0xab print as "ab" 32 times.
        let preset = CaRunSettings {
            source: CaSource::Preset,
            default_h_m: 5556.0,
            default_v_ft: 1000.0,
            look_ahead_ns: 120_000_000_000,
            preset_sha256: Some([0xab; 32]),
        };
        assert_eq!(
            ca_settings_text(&preset),
            format!(
                "CA_h_m\t5556\nCA_v_ft\t1000\nCA_lookahead_ns\t120000000000\nCA_source\tpreset\nCA_preset_sha256\t{}\n",
                "ab".repeat(32)
            )
        );
    }
}
