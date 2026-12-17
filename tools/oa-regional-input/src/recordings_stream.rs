//! Guarded bounded OAF segment merger for the full-day H2 profile.
//!
//! Each file is scanned incrementally. A single decoded message frame is copied out at a time;
//! gzip and OAF buffers are fixed-size. At most one current frame plus bounded chunk output is
//! retained per input file while a deterministic k-way merge feeds the caller.

use crate::feed_gap::{FeedGate, GateError};
use crate::recordings_reader::{RecordedFrame, RecordingSource};
use oa_feed::{FrameError, FrameReader, FrameWorkBudget, FrameWorkStats, Kind, MAX_FRAME_LEN};
use oa_zip::{GzipReader, InflateLimits};
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_H2_INPUT_STREAMS: usize = 32;
pub const MAX_H2_PHYSICAL_INPUT_BYTES: u64 = 16 * 1024 * 1024 * 1024;
pub const MAX_H2_EXPANDED_INPUT_BYTES: u64 = 64 * 1024 * 1024 * 1024;
pub const MAX_H2_INPUT_FRAMES: u64 = 20_000_000;
pub const MAX_H2_FRAME_WORK_UNITS: u64 = 128 * 1024 * 1024 * 1024;
pub const MAX_PENDING_FRAMES_PER_STREAM: usize = 4_096;
pub const MAX_PENDING_FRAME_BYTES_PER_STREAM: usize = 4 * 1024 * 1024;
const INPUT_CHUNK_BYTES: usize = 4 * 1024;
type StreamSortKey = (i64, u8, u64, u8, u64);
type SelectedStream = Option<(usize, StreamSortKey)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamInput {
    pub source: RecordingSource,
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamCounts {
    pub frames: u64,
    pub messages: u64,
    pub status_frames: u64,
    pub reject_frames: u64,
    pub outside_window_frames: u64,
    pub outside_window_messages: u64,
    pub outside_window_status_frames: u64,
    pub outside_window_reject_frames: u64,
    /// OAF1 archive ADS-B messages decoded before the requested start for quality warmup.
    pub adsb_warmup_frames: u64,
    pub physical_bytes: u64,
    pub expanded_bytes: u64,
    pub frame_work_units: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamDigest {
    pub source: RecordingSource,
    pub stream_index: u8,
    pub bytes: u64,
    pub expanded_bytes: u64,
    pub gzip: bool,
    pub sha256: [u8; 32],
    pub messages: u64,
    pub first_frame_receive_ns: Option<i64>,
    pub last_frame_receive_ns: Option<i64>,
    pub max_frame_gap_ns: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamSummary {
    pub counts: StreamCounts,
    pub streams: Vec<StreamDigest>,
}

/// Aggregate-only result of adapting OAF input through the existing normalized-event adapter.
/// A caller can repeat the guarded stream for an independent runtime; no day-sized event vector
/// or payload spool is created here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedStreamSummary {
    pub recording: StreamSummary,
    pub normalized_events: u64,
    pub quarantine_rows: u64,
    pub manual_handling_required: u64,
    pub unprocessed_frames: u64,
    /// Per-input-source diagnostics for adapter refusals, including oversized receipt groups.
    pub source_counts: [NormalizedInputCounts; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NormalizedInputCounts {
    pub message_frames: u64,
    pub candidate_events_before_receipt_filter: u64,
    pub max_candidate_events_per_frame: u64,
    /// OAF1 ADS-B rows excluded by their own source time, rather than the frame's first-report time.
    pub outside_window_events: u64,
    /// Excluded pre-start ADS-B rows processed only to warm carried quality state.
    pub adsb_warmup_events: u64,
    /// ADS-B rows that carried quality fields the full quality cache could not keep. They are
    /// tracked on their own fields, never dropped for it.
    pub quality_cache_full: u64,
    /// Frames that were not OAF messages, and frames whose metadata was invalid: refused.
    pub nonmessage_frames_refused: u64,
    pub invalid_frame_metadata: u64,
    /// Frames refused for their receipt time: negative, zero, in the sealed window, overflowing
    /// the issue cutoff, or with a sealed issue cutoff.
    pub cutoff_negative_refused: u64,
    pub cutoff_zero_refused: u64,
    pub cutoff_sealed_receipt_refused: u64,
    pub cutoff_overflow_refused: u64,
    pub cutoff_sealed_issue_refused: u64,
    /// Outages of this source's feed (no group for longer than the frame-gap limit), each marked
    /// by a `FEED DOWN` and `FEED UP` pair in the normalized output.
    pub feed_outages: u64,
    pub quarantine_rows: u64,
    pub quarantine_reason_counts: [u64; oa_quarantine::REASON_COUNTER_COUNT],
    pub adsb_rows_in: u64,
    pub adsb_rows_dropped: u64,
    pub adsb_payload_refused: u64,
    pub adsb_rows_over_capacity: u64,
    pub adsb_output_capacity_refusals: u64,
    pub adsb_quality_removed: [u64; 13],
    pub adsb_ground_excluded: u64,
    pub adsb_unknown_ground_refused: u64,
    pub adsb_surface_obstacle_no_baro: u64,
    pub adsb_ground_contradicted: u64,
    pub adsb_source_ahead_refused: u64,
    pub adsb_source_time_regressions: u64,
    pub adsb_rows_order_refused: u64,
    pub adsb_velocity_unavailable: u64,
    pub adsb_unknown_gufi_positions: u64,
    pub adsb_squawk_invalid: u64,
    pub invalid_position_rows: u64,
    pub source_after_receipt: u64,
    pub sfdps_rows_decoded: u64,
    pub sfdps_rows_refused: u64,
    pub sfdps_rows_no_operations: u64,
    pub sfdps_route_text_unusable: u64,
    pub sfdps_operations_unusable: u64,
    pub sfdps_owner_unknown: u64,
    pub sfdps_rows_positive_address: u64,
    pub sfdps_rows_nonempty_callsign: u64,
    pub sfdps_emitted_operations: [u64; oa_flight::OP_COUNT],
    pub sfdps_unsupported_operations: [u64; oa_flight::OP_COUNT],
    pub invalid_operation_time: u64,
    pub invalid_operation_identity: u64,
    pub invalid_operation_centre: u64,
    pub invalid_operation_address: u64,
    pub sfdps_field_errors: u64,
    pub sfdps_rejected_messages: u64,
    pub sfdps_payload_refused: u64,
    pub sfdps_timestamp_precision_refused: u64,
    pub sfdps_frames_over_capacity: u64,
    /// Messages the decoder could not fit in its row table (lost rows), and the same count as
    /// the adapter's capacity quarantine reports it.
    pub sfdps_not_decoded: u64,
    pub sfdps_rows_not_decoded_capacity: u64,
    pub sfdps_sealed_messages: u64,
    pub sfdps_no_status: u64,
    pub sfdps_handoff_incomplete: u64,
    pub sfdps_handoff_unknown_unit: u64,
    pub sfdps_handoff_receiving_only: u64,
    pub sfdps_departure_not_active: u64,
    pub sfdps_positions_unmapped: u64,
    pub sfdps_unknown_elements: u64,
    pub sfdps_unknown_attributes: u64,
    pub sfdps_unknown_overflow: u64,
    pub sfdps_unbound_flight_updates: u64,
    pub sfdps_output_capacity_refusals: u64,
}

impl NormalizedInputCounts {
    /// What this source's feed lost to a source time after receipt. ADS-B keeps rows stamped up
    /// to `MAX_SOURCE_AHEAD_NS` after receipt and refuses the rest; SFDPS refuses every such row.
    pub fn feed_loss(&self, adsb: bool) -> crate::recordings::FeedLoss {
        if adsb {
            crate::recordings::FeedLoss {
                feed: "adsb",
                after_receipt: self.source_after_receipt,
                refused: self.adsb_source_ahead_refused,
                total: self.adsb_rows_in,
            }
        } else {
            crate::recordings::FeedLoss {
                feed: "sfdps",
                after_receipt: self.source_after_receipt,
                refused: self.source_after_receipt,
                total: self.sfdps_rows_decoded,
            }
        }
    }
}

impl NormalizedStreamSummary {
    /// Why the import is INCOMPLETE, one reason per cause, or empty when no item was dropped to a
    /// cap and no feed lost more than half its rows to a source time after receipt.
    pub fn incomplete_reasons(&self) -> Vec<String> {
        let mut reasons = Vec::new();
        let capacity = self
            .source_counts
            .iter()
            .map(|source| {
                source
                    .adsb_output_capacity_refusals
                    .saturating_add(source.sfdps_output_capacity_refusals)
            })
            .fold(self.unprocessed_frames, u64::saturating_add);
        if capacity > 0 {
            reasons.push(format!("capacity_dropped={capacity}"));
        }
        for (source, adsb) in self.source_counts.iter().zip([true, false]) {
            let loss = source.feed_loss(adsb);
            if loss.incomplete() {
                reasons.push(format!(
                    "{}_source_after_receipt_refused={}/{}",
                    loss.feed, loss.refused, loss.total
                ));
            }
        }
        reasons
    }
}

const MAX_PENDING_NORMALIZED_EVENTS: usize = crate::recordings::MAX_ADSB_ROWS_PER_ADAPTATION;
type AdsbFrameKey = (u8, u64, u64);

#[derive(Clone, Copy)]
struct PendingAdsbFrameCounts {
    remaining_rows: usize,
    candidate_events: u64,
}

struct PendingNormalizedEvent {
    event: crate::input::NormalizedEvent,
    provenance: crate::recordings::EventProvenance,
    arrival_order: u64,
}

struct PendingAdsbReport {
    row: crate::recordings::DecodedAdsbRow,
    arrival_order: u64,
}

impl PendingAdsbReport {
    fn key(&self) -> (i64, u8, u64, usize, u64) {
        let (receipt_ns, stream_index, frame_sequence, ordinal) = self.row.merge_key();
        (
            receipt_ns,
            stream_index,
            frame_sequence,
            ordinal,
            self.arrival_order,
        )
    }

    fn frame_key(&self) -> AdsbFrameKey {
        (
            self.row.stream_index(),
            self.row.frame_sequence(),
            self.row.byte_offset(),
        )
    }
}

impl PartialEq for PendingAdsbReport {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for PendingAdsbReport {}

impl PartialOrd for PendingAdsbReport {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PendingAdsbReport {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl PendingNormalizedEvent {
    fn key(&self) -> (i64, crate::input::SourceKind, u64, u64) {
        (
            self.event.receipt_ns,
            self.event.source,
            self.event.sequence,
            self.arrival_order,
        )
    }
}

impl PartialEq for PendingNormalizedEvent {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for PendingNormalizedEvent {}

impl PartialOrd for PendingNormalizedEvent {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PendingNormalizedEvent {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceCoverage {
    pub source: RecordingSource,
    pub first_frame_receive_ns: Option<i64>,
    pub last_frame_receive_ns: Option<i64>,
    pub largest_gap_ns: i64,
    pub full_window_covered: bool,
}

/// Reconcile OAF recorder-frame activity intervals (Message, Status, and Reject) against a
/// predeclared half-open window. This is not message-data coverage; status heartbeats can bridge
/// a frame-activity gap without proving source messages were present. Gaps never erase delivered
/// comparisons.
pub fn source_coverage(
    streams: &[StreamDigest],
    source: RecordingSource,
    window: (i64, i64),
    allowed_gap_ns: i64,
) -> Result<SourceCoverage, String> {
    let (start, end) = window;
    if start < 0 || start >= end || allowed_gap_ns < 0 {
        return Err("invalid source coverage window or gap limit".into());
    }
    let mut intervals = Vec::new();
    intervals
        .try_reserve_exact(streams.len())
        .map_err(|_| "coverage interval allocation refused")?;
    let mut largest_gap = 0i64;
    for stream in streams.iter().filter(|stream| stream.source == source) {
        match (stream.first_frame_receive_ns, stream.last_frame_receive_ns) {
            (Some(first), Some(last)) if first <= last => {
                intervals.push((first, last));
                largest_gap = largest_gap.max(stream.max_frame_gap_ns);
            }
            (None, None) => {}
            _ => return Err("input stream has inconsistent frame coverage clocks".into()),
        }
    }
    intervals.sort_unstable_by_key(|(first, _)| *first);
    let Some((first_frame_receive_ns, first_end)) = intervals.first().copied() else {
        return Ok(SourceCoverage {
            source,
            first_frame_receive_ns: None,
            last_frame_receive_ns: None,
            largest_gap_ns: end.checked_sub(start).ok_or("coverage span overflow")?,
            full_window_covered: false,
        });
    };
    let mut covered_end = first_end;
    largest_gap = largest_gap.max(first_frame_receive_ns.saturating_sub(start));
    for (interval_start, interval_end) in intervals.iter().copied().skip(1) {
        if interval_start > covered_end {
            largest_gap = largest_gap.max(
                interval_start
                    .checked_sub(covered_end)
                    .ok_or("coverage gap overflow")?,
            );
        }
        covered_end = covered_end.max(interval_end);
    }
    let last_frame_receive_ns = covered_end;
    largest_gap = largest_gap.max(
        end.saturating_sub(1)
            .saturating_sub(last_frame_receive_ns)
            .max(0),
    );
    Ok(SourceCoverage {
        source,
        first_frame_receive_ns: Some(first_frame_receive_ns),
        last_frame_receive_ns: Some(last_frame_receive_ns),
        largest_gap_ns: largest_gap,
        full_window_covered: largest_gap <= allowed_gap_ns,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Limits {
    physical_bytes: u64,
    expanded_bytes: u64,
    frames: u64,
    work_units: u64,
}

impl Limits {
    /// The limits of a session that reads `days` consecutive days as one: each day keeps the room
    /// one day has, so a session of several days is not ended by a cap meant for a single day.
    fn for_days(self, days: u64) -> Self {
        let days = days.max(1);
        Self {
            physical_bytes: self.physical_bytes.saturating_mul(days),
            expanded_bytes: self.expanded_bytes.saturating_mul(days),
            frames: self.frames.saturating_mul(days),
            work_units: self.work_units.saturating_mul(days),
        }
    }
}

/// The normalized events one day may hold; a session of several days has this many for each.
const NORMALIZED_EVENTS_PER_DAY: u64 = 10_000_000;

const H2_LIMITS: Limits = Limits {
    physical_bytes: MAX_H2_PHYSICAL_INPUT_BYTES,
    expanded_bytes: MAX_H2_EXPANDED_INPUT_BYTES,
    frames: MAX_H2_INPUT_FRAMES,
    work_units: MAX_H2_FRAME_WORK_UNITS,
};

struct GlobalBudget {
    counts: StreamCounts,
    limits: Limits,
}

impl GlobalBudget {
    fn add_physical(&mut self, amount: usize) -> Result<(), String> {
        let amount = u64::try_from(amount).map_err(|_| "physical byte count overflow")?;
        let next = self
            .counts
            .physical_bytes
            .checked_add(amount)
            .ok_or("physical byte count overflow")?;
        if next > self.limits.physical_bytes {
            return Err("H2 aggregate physical input byte cap exceeded".into());
        }
        self.counts.physical_bytes = next;
        Ok(())
    }

    fn add_expanded(&mut self, amount: usize) -> Result<(), String> {
        let amount = u64::try_from(amount).map_err(|_| "expanded byte count overflow")?;
        let next = self
            .counts
            .expanded_bytes
            .checked_add(amount)
            .ok_or("expanded byte count overflow")?;
        if next > self.limits.expanded_bytes {
            return Err("H2 aggregate expanded input byte cap exceeded".into());
        }
        self.counts.expanded_bytes = next;
        Ok(())
    }

    fn add_frame(&mut self) -> Result<(), String> {
        let next = self
            .counts
            .frames
            .checked_add(1)
            .ok_or("input frame count overflow")?;
        if next > self.limits.frames {
            return Err("H2 input frame cap exceeded".into());
        }
        self.counts.frames = next;
        Ok(())
    }

    fn add_work(&mut self, amount: u64) -> Result<(), String> {
        let next = self
            .counts
            .frame_work_units
            .checked_add(amount)
            .ok_or("frame work count overflow")?;
        if next > self.limits.work_units {
            return Err("H2 OAF work cap exceeded".into());
        }
        self.counts.frame_work_units = next;
        Ok(())
    }
}

struct OafStream<'a> {
    source: RecordingSource,
    stream_index: u8,
    path: PathBuf,
    file: File,
    expected_len: u64,
    receive_window_ns: Option<(i64, i64)>,
    physical_read: u64,
    expanded_read: u64,
    input_eof: bool,
    decoder_finished: bool,
    gzip: Option<GzipReader>,
    gzip_probe_done: bool,
    chunk: [u8; INPUT_CHUNK_BYTES],
    reader: FrameReader<'a>,
    pending: VecDeque<RecordedFrame>,
    pending_bytes: usize,
    hash: oa_sha256::Sha256,
    hash_final: Option<[u8; 32]>,
    prior_receipt_ns: Option<i64>,
    coverage_prior_receipt_ns: Option<i64>,
    first_frame_receive_ns: Option<i64>,
    last_frame_receive_ns: Option<i64>,
    max_frame_gap_ns: i64,
    prior_work: FrameWorkStats,
    counts: StreamCounts,
}

impl<'a> OafStream<'a> {
    fn new(
        source: RecordingSource,
        stream_index: u8,
        path: &Path,
        file: File,
        expected_len: u64,
        receive_window_ns: Option<(i64, i64)>,
        scratch: &'a mut [u8],
    ) -> Result<Self, String> {
        let reader = FrameReader::new(scratch).map_err(|_| "OAF frame buffer too small")?;
        let mut pending = VecDeque::new();
        pending
            .try_reserve_exact(MAX_PENDING_FRAMES_PER_STREAM.min(64))
            .map_err(|_| "OAF pending queue allocation refused")?;
        Ok(Self {
            source,
            stream_index,
            path: path.to_path_buf(),
            file,
            expected_len,
            receive_window_ns,
            physical_read: 0,
            expanded_read: 0,
            input_eof: false,
            decoder_finished: false,
            gzip: None,
            gzip_probe_done: false,
            chunk: [0; INPUT_CHUNK_BYTES],
            reader,
            pending,
            pending_bytes: 0,
            hash: oa_sha256::Sha256::new(),
            hash_final: None,
            prior_receipt_ns: None,
            coverage_prior_receipt_ns: None,
            first_frame_receive_ns: None,
            last_frame_receive_ns: None,
            max_frame_gap_ns: 0,
            prior_work: FrameWorkStats::default(),
            counts: StreamCounts::default(),
        })
    }

    fn note_work(&mut self, budget: &mut GlobalBudget) -> Result<(), String> {
        let now = self.reader.work_stats();
        let delta = now
            .scan_positions
            .checked_sub(self.prior_work.scan_positions)
            .and_then(|value| {
                value.checked_add(now.crc_bytes.checked_sub(self.prior_work.crc_bytes)?)
            })
            .and_then(|value| {
                value.checked_add(now.copied_bytes.checked_sub(self.prior_work.copied_bytes)?)
            })
            .and_then(|value| {
                value.checked_add(
                    now.compacted_bytes
                        .checked_sub(self.prior_work.compacted_bytes)?,
                )
            })
            .ok_or("OAF work counter regressed")?;
        budget.add_work(delta)?;
        self.counts.frame_work_units = self
            .counts
            .frame_work_units
            .checked_add(delta)
            .ok_or("per-stream OAF work count overflow")?;
        self.prior_work = now;
        Ok(())
    }

    fn drain_frames(&mut self, budget: &mut GlobalBudget) -> Result<(), String> {
        loop {
            let next = self
                .reader
                .next_with_budget(FrameWorkBudget::for_capacity(MAX_FRAME_LEN))
                .map_err(|error| format!("OAF work refusal: {error:?}"))?;
            let Some(next) = next else { break };
            let frame =
                next.map_err(|error: FrameError| format!("invalid OAF frame: {error:?}"))?;
            if frame.skipped_before != 0 {
                return Err(
                    "OAF resynchronization skipped bytes; full-day input is incomplete".into(),
                );
            }
            if frame.recv_unix_ns <= 0 || oa_sealed::in_sealed_window(frame.recv_unix_ns) {
                return Err("invalid or sealed OAF receive timestamp".into());
            }
            if self
                .prior_receipt_ns
                .is_some_and(|previous| frame.recv_unix_ns < previous)
            {
                return Err("OAF segment is not monotone by recorder receive time".into());
            }
            self.prior_receipt_ns = Some(frame.recv_unix_ns);
            budget.add_frame()?;
            self.counts.frames = self
                .counts
                .frames
                .checked_add(1)
                .ok_or("per-stream frame count overflow")?;
            let outside_window = self.receive_window_ns.is_some_and(|(start, end)| {
                frame.recv_unix_ns < start || frame.recv_unix_ns >= end
            });
            let archive_adsb_warmup = outside_window
                && self.source == RecordingSource::Adsb
                && frame.mono_ns().is_none()
                && frame.kind == Kind::Message
                && self.receive_window_ns.is_some_and(|(start, end)| {
                    frame.recv_unix_ns < start && frame.recv_unix_ns < end
                });
            if outside_window {
                self.counts.outside_window_frames = self
                    .counts
                    .outside_window_frames
                    .checked_add(1)
                    .ok_or("outside-window frame count overflow")?;
                budget.counts.outside_window_frames = budget
                    .counts
                    .outside_window_frames
                    .checked_add(1)
                    .ok_or("outside-window frame count overflow")?;
                if archive_adsb_warmup {
                    self.counts.adsb_warmup_frames = self
                        .counts
                        .adsb_warmup_frames
                        .checked_add(1)
                        .ok_or("ADS-B warmup frame count overflow")?;
                    budget.counts.adsb_warmup_frames = budget
                        .counts
                        .adsb_warmup_frames
                        .checked_add(1)
                        .ok_or("aggregate ADS-B warmup frame count overflow")?;
                }
                match frame.kind {
                    Kind::Message => {
                        self.counts.outside_window_messages = self
                            .counts
                            .outside_window_messages
                            .checked_add(1)
                            .ok_or("outside-window message count overflow")?;
                        budget.counts.outside_window_messages = budget
                            .counts
                            .outside_window_messages
                            .checked_add(1)
                            .ok_or("outside-window message count overflow")?;
                    }
                    Kind::Status => {
                        self.counts.status_frames = self
                            .counts
                            .status_frames
                            .checked_add(1)
                            .ok_or("status frame count overflow")?;
                        budget.counts.status_frames = budget
                            .counts
                            .status_frames
                            .checked_add(1)
                            .ok_or("status frame count overflow")?;
                        self.counts.outside_window_status_frames = self
                            .counts
                            .outside_window_status_frames
                            .checked_add(1)
                            .ok_or("outside-window status count overflow")?;
                        budget.counts.outside_window_status_frames = budget
                            .counts
                            .outside_window_status_frames
                            .checked_add(1)
                            .ok_or("outside-window status count overflow")?;
                    }
                    Kind::Reject => {
                        self.counts.reject_frames = self
                            .counts
                            .reject_frames
                            .checked_add(1)
                            .ok_or("reject frame count overflow")?;
                        budget.counts.reject_frames = budget
                            .counts
                            .reject_frames
                            .checked_add(1)
                            .ok_or("reject frame count overflow")?;
                        self.counts.outside_window_reject_frames = self
                            .counts
                            .outside_window_reject_frames
                            .checked_add(1)
                            .ok_or("outside-window reject count overflow")?;
                        budget.counts.outside_window_reject_frames = budget
                            .counts
                            .outside_window_reject_frames
                            .checked_add(1)
                            .ok_or("outside-window reject count overflow")?;
                    }
                }
                if !archive_adsb_warmup {
                    continue;
                }
            }
            if !outside_window {
                if let Some(previous) = self.coverage_prior_receipt_ns {
                    let gap = frame
                        .recv_unix_ns
                        .checked_sub(previous)
                        .ok_or("coverage gap overflow")?;
                    self.max_frame_gap_ns = self.max_frame_gap_ns.max(gap);
                } else {
                    self.first_frame_receive_ns = Some(frame.recv_unix_ns);
                }
                self.coverage_prior_receipt_ns = Some(frame.recv_unix_ns);
                self.last_frame_receive_ns = Some(frame.recv_unix_ns);
            }
            match frame.kind {
                Kind::Message => {
                    let payload_len = frame.payload.len();
                    let new_pending_bytes = self
                        .pending_bytes
                        .checked_add(payload_len)
                        .ok_or("pending frame byte count overflow")?;
                    if self.pending.len() >= MAX_PENDING_FRAMES_PER_STREAM
                        || new_pending_bytes > MAX_PENDING_FRAME_BYTES_PER_STREAM
                    {
                        return Err("per-stream OAF chunk output cap exceeded".into());
                    }
                    let mut payload = Vec::new();
                    payload
                        .try_reserve_exact(payload_len)
                        .map_err(|_| "OAF message allocation refused")?;
                    payload.extend_from_slice(frame.payload);
                    self.pending
                        .try_reserve(1)
                        .map_err(|_| "OAF pending queue allocation refused")?;
                    self.pending.push_back(RecordedFrame {
                        source: self.source,
                        stream_index: self.stream_index,
                        receipt_ns: frame.recv_unix_ns,
                        sequence: frame.seq,
                        jms_timestamp_ms: frame.jms_timestamp_ms,
                        mono_ns: frame.mono_ns(),
                        oaf_flags: frame.flags,
                        byte_offset: frame.offset,
                        skipped_before: frame.skipped_before,
                        kind: frame.kind,
                        payload,
                    });
                    self.pending_bytes = new_pending_bytes;
                    self.counts.messages = self
                        .counts
                        .messages
                        .checked_add(1)
                        .ok_or("message frame count overflow")?;
                }
                Kind::Status => {
                    self.counts.status_frames = self
                        .counts
                        .status_frames
                        .checked_add(1)
                        .ok_or("status frame count overflow")?;
                    budget.counts.status_frames = budget
                        .counts
                        .status_frames
                        .checked_add(1)
                        .ok_or("status frame count overflow")?;
                }
                Kind::Reject => {
                    self.counts.reject_frames = self
                        .counts
                        .reject_frames
                        .checked_add(1)
                        .ok_or("reject frame count overflow")?;
                    budget.counts.reject_frames = budget
                        .counts
                        .reject_frames
                        .checked_add(1)
                        .ok_or("reject frame count overflow")?;
                }
            }
        }
        self.note_work(budget)
    }

    fn feed_decoded(&mut self, mut bytes: &[u8], budget: &mut GlobalBudget) -> Result<(), String> {
        budget.add_expanded(bytes.len())?;
        self.expanded_read = self
            .expanded_read
            .checked_add(u64::try_from(bytes.len()).map_err(|_| "expanded byte count overflow")?)
            .ok_or("expanded byte count overflow")?;
        self.counts.expanded_bytes = self
            .counts
            .expanded_bytes
            .checked_add(u64::try_from(bytes.len()).map_err(|_| "expanded byte count overflow")?)
            .ok_or("per-stream expanded byte count overflow")?;
        while !bytes.is_empty() {
            // The bytes of a frame not yet whole are held at the start of the buffer, so the
            // frames of a recording, a few hundred bytes of a 4 MiB buffer, write only its first
            // pages and the rest stays the kernel's zero pages (row w2-43).
            self.reader
                .compact_with_remaining_budget(&mut FrameWorkBudget::for_capacity(MAX_FRAME_LEN))
                .map_err(|error| format!("OAF input work refusal: {error:?}"))?;
            let taken = self
                .reader
                .push_with_budget(bytes, FrameWorkBudget::for_capacity(MAX_FRAME_LEN))
                .map_err(|error| format!("OAF input work refusal: {error:?}"))?;
            if taken == 0 {
                self.drain_frames(budget)?;
                return Err("OAF reader could not make progress on bounded input".into());
            }
            bytes = bytes.get(taken..).ok_or("OAF input slicing failed")?;
            self.drain_frames(budget)?;
        }
        Ok(())
    }

    fn read_chunk(&mut self, budget: &mut GlobalBudget) -> Result<(), String> {
        if self.input_eof {
            return Ok(());
        }
        let mut chunk = std::mem::replace(&mut self.chunk, [0u8; INPUT_CHUNK_BYTES]);
        let read = self
            .file
            .read(&mut chunk)
            .map_err(|error| error.to_string())?;
        if read == 0 {
            self.chunk = chunk;
            self.input_eof = true;
            if self.physical_read != self.expected_len {
                return Err("input file changed while streaming".into());
            }
            if let Some(gzip) = self.gzip.as_ref() {
                let summary = gzip.finish();
                if summary.truncated.is_some() || summary.members == 0 {
                    return Err("gzip segment is truncated or contains no verified members".into());
                }
            }
            if self.gzip_probe_done && self.gzip.is_none() && self.expected_len == 0 {
                return Err("empty OAF segment refused".into());
            }
            if let Some(error) = self.reader.finish() {
                return Err(format!("truncated OAF segment: {error:?}"));
            }
            self.drain_frames(budget)?;
            self.decoder_finished = true;
            self.hash_final = Some(self.hash.clone().finalize());
            return Ok(());
        }
        budget.add_physical(read)?;
        self.physical_read = self
            .physical_read
            .checked_add(u64::try_from(read).map_err(|_| "physical byte count overflow")?)
            .ok_or("physical byte count overflow")?;
        if self.physical_read > self.expected_len {
            return Err("input file grew beyond guarded length".into());
        }
        let bytes = chunk.get(..read).ok_or("input chunk bounds")?;
        self.hash
            .update(bytes)
            .map_err(|error| format!("input hash update: {error:?}"))?;
        if !self.gzip_probe_done {
            self.gzip_probe_done = true;
            let has_magic = bytes.starts_with(&[0x1f, 0x8b]);
            let requires_gzip = self
                .path
                .extension()
                .is_some_and(|extension| extension == "gz");
            if requires_gzip && !has_magic {
                return Err(".gz input has no gzip header".into());
            }
            if has_magic {
                self.gzip = Some(GzipReader::new(InflateLimits {
                    max_output: H2_LIMITS.expanded_bytes,
                    max_ratio: 200,
                    ratio_exempt_bytes: 1024 * 1024,
                }));
            }
        }
        if let Some(mut gzip) = self.gzip.take() {
            let mut sink_error = None;
            let result = gzip.push(bytes, &mut |expanded: &[u8]| {
                if let Err(error) = self.feed_decoded(expanded, budget) {
                    sink_error = Some(error.clone());
                    return Err(error);
                }
                Ok::<(), String>(())
            });
            self.gzip = Some(gzip);
            if let Some(error) = sink_error {
                return Err(error);
            }
            result.map_err(|error| format!("gzip segment invalid: {error}"))?;
        } else {
            self.feed_decoded(bytes, budget)?;
        }
        self.counts.physical_bytes = self
            .counts
            .physical_bytes
            .checked_add(u64::try_from(read).map_err(|_| "physical byte count overflow")?)
            .ok_or("per-stream physical byte count overflow")?;
        self.chunk = chunk;
        Ok(())
    }

    fn next_message(&mut self, budget: &mut GlobalBudget) -> Result<Option<RecordedFrame>, String> {
        loop {
            if let Some(frame) = self.pending.pop_front() {
                self.pending_bytes = self
                    .pending_bytes
                    .checked_sub(frame.payload.len())
                    .ok_or("pending frame byte count underflow")?;
                return Ok(Some(frame));
            }
            if self.decoder_finished {
                return Ok(None);
            }
            self.read_chunk(budget)?;
        }
    }

    fn digest(&self) -> Result<StreamDigest, String> {
        let sha256 = self
            .hash_final
            .ok_or("input stream was not fully consumed")?;
        Ok(StreamDigest {
            source: self.source,
            stream_index: self.stream_index,
            bytes: self.physical_read,
            expanded_bytes: self.expanded_read,
            gzip: self.gzip.is_some(),
            sha256,
            messages: self.counts.messages,
            first_frame_receive_ns: self.first_frame_receive_ns,
            last_frame_receive_ns: self.last_frame_receive_ns,
            max_frame_gap_ns: self.max_frame_gap_ns,
        })
    }
}

fn sort_key(frame: &RecordedFrame) -> (i64, u8, u64, u8, u64) {
    (
        frame.receipt_ns,
        frame.stream_index,
        frame.sequence,
        match frame.source {
            RecordingSource::Adsb => 0,
            RecordingSource::Sfdps => 1,
        },
        frame.byte_offset,
    )
}

/// Stream and merge bounded OAF segments. Input streams must each be monotone; no source payload
/// or frame history is retained after the visitor returns. Every file is guarded before it is
/// opened and its SHA-256 is computed over the exact bytes read from that descriptor.
///
/// Stream one predeclared half-open UTC receive-time interval. Frames outside the interval are
/// still included in byte/frame/work accounting and timestamp-order checks, then counted and
/// skipped before message payload normalization. `None` preserves the general-purpose behavior.
pub fn stream_oaf_segments_in_window(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    visit: impl FnMut(RecordedFrame) -> Result<(), String>,
) -> Result<StreamSummary, String> {
    stream_oaf_segments_days(inputs, receive_window_ns, 1, visit)
}

/// [`stream_oaf_segments_in_window`] for a session of `days` consecutive days of one source,
/// whose caps are those of one day for each day.
pub fn stream_oaf_segments_days(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    days: u64,
    visit: impl FnMut(RecordedFrame) -> Result<(), String>,
) -> Result<StreamSummary, String> {
    stream_oaf_segments_limited(inputs, receive_window_ns, H2_LIMITS.for_days(days), visit)
}

/// [`stream_oaf_segments_days`] under the given caps, so a test can put a cap at a boundary.
fn stream_oaf_segments_limited(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    limits: Limits,
    mut visit: impl FnMut(RecordedFrame) -> Result<(), String>,
) -> Result<StreamSummary, String> {
    if inputs.is_empty() || inputs.len() > MAX_H2_INPUT_STREAMS {
        return Err("H2 input stream count outside fixed bounds".into());
    }
    if receive_window_ns.is_some_and(|(start, end)| start < 0 || start >= end) {
        return Err("invalid H2 receive-time window".into());
    }
    if receive_window_ns.is_some()
        && (!inputs
            .iter()
            .any(|input| input.source == RecordingSource::Adsb)
            || !inputs
                .iter()
                .any(|input| input.source == RecordingSource::Sfdps))
    {
        return Err("full-day H2 partition requires both ADS-B and SFDPS streams".into());
    }
    let mut opened = Vec::new();
    opened
        .try_reserve_exact(inputs.len())
        .map_err(|_| "input descriptor allocation refused")?;
    let mut physical_preflight = 0u64;
    for input in inputs {
        let (file, len) = oa_sealed::open_regular(&input.path)
            .map_err(|error| format!("guarded input refused: {error}"))?;
        physical_preflight = physical_preflight
            .checked_add(len)
            .ok_or("physical input preflight overflow")?;
        if physical_preflight > limits.physical_bytes {
            return Err("H2 aggregate physical input cap exceeded before reading".into());
        }
        opened.push((file, len));
    }
    let mut scratch = Vec::new();
    scratch
        .try_reserve_exact(inputs.len())
        .map_err(|_| "OAF scratch inventory allocation refused")?;
    for _ in inputs {
        scratch.push(crate::recordings_reader::zeroed_frame_buffer());
    }
    let mut streams = Vec::new();
    streams
        .try_reserve_exact(inputs.len())
        .map_err(|_| "stream reader allocation refused")?;
    for (index, ((input, (file, len)), buffer)) in inputs
        .iter()
        .zip(opened)
        .zip(scratch.iter_mut())
        .enumerate()
    {
        let stream_index = u8::try_from(index).map_err(|_| "stream index overflow")?;
        streams.push(OafStream::new(
            input.source,
            stream_index,
            input.path.as_path(),
            file,
            len,
            receive_window_ns,
            buffer.as_mut_slice(),
        )?);
    }
    let mut budget = GlobalBudget {
        counts: StreamCounts::default(),
        limits,
    };
    let mut heads = Vec::new();
    heads
        .try_reserve_exact(streams.len())
        .map_err(|_| "stream head allocation refused")?;
    heads.resize_with(streams.len(), || None);
    loop {
        for (index, stream) in streams.iter_mut().enumerate() {
            let head = heads.get_mut(index).ok_or("stream head invariant")?;
            if head.is_none() {
                *head = stream.next_message(&mut budget)?;
            }
        }
        let mut selected: SelectedStream = None;
        for (index, head) in heads.iter().enumerate() {
            let Some(frame) = head.as_ref() else { continue };
            let key = sort_key(frame);
            if selected.is_none_or(|(_, prior)| key < prior) {
                selected = Some((index, key));
            }
        }
        let Some((index, _)) = selected else { break };
        let frame = heads
            .get_mut(index)
            .and_then(Option::take)
            .ok_or("selected stream head disappeared")?;
        visit(frame)?;
        budget.counts.messages = budget
            .counts
            .messages
            .checked_add(1)
            .ok_or("aggregate message frame count overflow")?;
    }
    let mut digests = Vec::new();
    digests
        .try_reserve_exact(streams.len())
        .map_err(|_| "stream digest allocation refused")?;
    for stream in &streams {
        digests.push(stream.digest()?);
    }
    Ok(StreamSummary {
        counts: budget.counts,
        streams: digests,
    })
}

/// Adapt a bounded ordered OAF stream to normalized events without retaining the day. The visitor
/// receives complete issue-time groups in deterministic source/sequence order. This is suitable
/// for multiple independent runtime passes: each caller repeats the guarded source read and owns
/// its own runtime state.
pub fn stream_normalized_events(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
) -> Result<NormalizedStreamSummary, String> {
    stream_normalized_events_days(inputs, receive_window_ns, centre, 1, visit)
}

/// [`stream_normalized_events`] for a session that reads `days` consecutive days of ADS-B as
/// one stream, with the caps of one day for each day.
pub fn stream_normalized_events_days(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    days: u64,
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
) -> Result<NormalizedStreamSummary, String> {
    stream_normalized_events_days_marked(inputs, receive_window_ns, centre, days, visit, || {})
}

/// [`stream_normalized_events_days`] that calls `input_end` once every input has been read to its
/// end (hashed and checked) and before the events the normalizer still holds are handed on. A
/// caller that times the events it is given uses it to tell the read of the rest of the input
/// from the work of an event.
pub fn stream_normalized_events_days_marked(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    days: u64,
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
    input_end: impl FnOnce(),
) -> Result<NormalizedStreamSummary, String> {
    stream_normalized_events_limited(
        inputs,
        receive_window_ns,
        centre,
        H2_LIMITS.for_days(days),
        NORMALIZED_EVENTS_PER_DAY.saturating_mul(days.max(1)),
        visit,
        input_end,
    )
}

/// [`stream_normalized_events_days`] under the given caps, so a test can put a cap at a boundary.
fn stream_normalized_events_limited(
    inputs: &[StreamInput],
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    limits: Limits,
    event_cap: u64,
    visit: impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
    input_end: impl FnOnce(),
) -> Result<NormalizedStreamSummary, String> {
    if !crate::input::is_valid_centre_code(&centre) {
        return Err("normalization centre must be a valid padded ASCII alphanumeric code".into());
    }
    let mut normalizer = NormalizedStreamState::new(receive_window_ns, centre, visit)?;
    normalizer.event_cap = event_cap;
    let recording = stream_oaf_segments_limited(inputs, receive_window_ns, limits, |frame| {
        normalizer.process_frame(frame)
    })?;
    input_end();
    normalizer.finish(recording)
}

fn accumulate_adapter_diagnostics(
    source: &mut NormalizedInputCounts,
    adapter: &crate::recordings::RecordedAdapterCounts,
    source_index: usize,
) -> Result<(), String> {
    macro_rules! add {
        ($field:ident) => {
            source.$field = source
                .$field
                .checked_add(adapter.$field)
                .ok_or(concat!(stringify!($field), " aggregate overflow"))?;
        };
    }
    add!(nonmessage_frames_refused);
    add!(invalid_frame_metadata);
    add!(cutoff_negative_refused);
    add!(cutoff_zero_refused);
    add!(cutoff_sealed_receipt_refused);
    add!(cutoff_overflow_refused);
    add!(cutoff_sealed_issue_refused);
    match source_index {
        0 => {
            add!(adsb_rows_in);
            add!(adsb_rows_dropped);
            add!(adsb_payload_refused);
            add!(adsb_rows_over_capacity);
            source.adsb_output_capacity_refusals = source
                .adsb_output_capacity_refusals
                .checked_add(adapter.output_capacity_refusals)
                .ok_or("adsb_output_capacity_refusals aggregate overflow")?;
            add!(adsb_ground_excluded);
            add!(adsb_unknown_ground_refused);
            add!(adsb_surface_obstacle_no_baro);
            add!(adsb_ground_contradicted);
            add!(adsb_source_ahead_refused);
            add!(adsb_source_time_regressions);
            add!(adsb_rows_order_refused);
            add!(adsb_velocity_unavailable);
            add!(adsb_unknown_gufi_positions);
            add!(adsb_squawk_invalid);
            add!(invalid_position_rows);
            add!(source_after_receipt);
            for (total, count) in source
                .adsb_quality_removed
                .iter_mut()
                .zip(adapter.adsb_quality_removed)
            {
                *total = total
                    .checked_add(count)
                    .ok_or("ADS-B quality diagnostic overflow")?;
            }
        }
        1 => {
            add!(sfdps_rows_decoded);
            add!(sfdps_rows_refused);
            add!(sfdps_rows_no_operations);
            add!(sfdps_route_text_unusable);
            add!(sfdps_operations_unusable);
            add!(sfdps_owner_unknown);
            add!(sfdps_rows_positive_address);
            add!(sfdps_rows_nonempty_callsign);
            add!(invalid_operation_time);
            add!(source_after_receipt);
            add!(invalid_operation_identity);
            add!(invalid_operation_centre);
            add!(invalid_operation_address);
            add!(sfdps_field_errors);
            add!(sfdps_rejected_messages);
            add!(sfdps_payload_refused);
            add!(sfdps_timestamp_precision_refused);
            add!(sfdps_frames_over_capacity);
            add!(sfdps_not_decoded);
            add!(sfdps_rows_not_decoded_capacity);
            add!(sfdps_sealed_messages);
            add!(sfdps_no_status);
            add!(sfdps_handoff_incomplete);
            add!(sfdps_handoff_unknown_unit);
            add!(sfdps_handoff_receiving_only);
            add!(sfdps_departure_not_active);
            add!(sfdps_positions_unmapped);
            add!(sfdps_unknown_elements);
            add!(sfdps_unknown_attributes);
            add!(sfdps_unknown_overflow);
            // Unprefixed in the adapter counts; at source index 1 they are SFDPS's alone.
            source.sfdps_unbound_flight_updates = source
                .sfdps_unbound_flight_updates
                .checked_add(adapter.unbound_flight_updates)
                .ok_or("sfdps_unbound_flight_updates aggregate overflow")?;
            source.sfdps_output_capacity_refusals = source
                .sfdps_output_capacity_refusals
                .checked_add(adapter.output_capacity_refusals)
                .ok_or("sfdps_output_capacity_refusals aggregate overflow")?;
            for (total, count) in source
                .sfdps_emitted_operations
                .iter_mut()
                .zip(adapter.sfdps_emitted_operations)
            {
                *total = total
                    .checked_add(count)
                    .ok_or("SFDPS emitted-operation diagnostic overflow")?;
            }
            for (total, count) in source
                .sfdps_unsupported_operations
                .iter_mut()
                .zip(adapter.unsupported_operations)
            {
                *total = total
                    .checked_add(count)
                    .ok_or("SFDPS unsupported-operation diagnostic overflow")?;
            }
        }
        _ => return Err("normalized source index invariant".into()),
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
struct NormalizedAdapterCounts {
    normalized_events: u64,
    quarantine_rows: u64,
    manual_handling_required: u64,
    unprocessed_frames: u64,
    source_counts: [NormalizedInputCounts; 2],
}

struct NormalizedStreamState<F> {
    /// The most normalized events the stream may produce: one day's for each day read.
    event_cap: u64,
    receive_window_ns: Option<(i64, i64)>,
    centre: [u8; 4],
    sequence_starts: [u64; 2],
    pending_group: Vec<(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
    )>,
    pending_heap: BinaryHeap<Reverse<PendingNormalizedEvent>>,
    pending_adsb_rows: BinaryHeap<Reverse<PendingAdsbReport>>,
    pending_adsb_frames: HashMap<AdsbFrameKey, PendingAdsbFrameCounts>,
    pending_arrival_order: u64,
    pending_adsb_arrival_order: u64,
    /// The buffers the archive frames are decoded through, refilled by each frame.
    decode_scratch: crate::recordings::AdsbDecodeScratch,
    sequencer: StreamSequencer,
    gate: FeedGate,
    quality_cache: oa_track::adsb::AdsbQualityCache,
    counts: NormalizedAdapterCounts,
    visit: F,
}

impl<F> NormalizedStreamState<F>
where
    F: FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
{
    fn new(
        receive_window_ns: Option<(i64, i64)>,
        centre: [u8; 4],
        visit: F,
    ) -> Result<Self, String> {
        let mut pending_group = Vec::new();
        pending_group
            .try_reserve_exact(crate::session::MAX_EVENTS_PER_RECEIPT)
            .map_err(|_| "normalized event group allocation refused")?;
        let mut pending_heap = BinaryHeap::new();
        pending_heap
            .try_reserve(crate::session::MAX_EVENTS_PER_RECEIPT)
            .map_err(|_| "normalized watermark queue allocation refused")?;
        Ok(Self {
            event_cap: NORMALIZED_EVENTS_PER_DAY,
            receive_window_ns,
            centre,
            sequence_starts: [0; 2],
            pending_group,
            pending_heap,
            pending_adsb_rows: BinaryHeap::new(),
            pending_adsb_frames: HashMap::new(),
            pending_arrival_order: 0,
            pending_adsb_arrival_order: 0,
            decode_scratch: crate::recordings::AdsbDecodeScratch::default(),
            sequencer: StreamSequencer::default(),
            gate: FeedGate::new(centre),
            quality_cache: oa_track::adsb::AdsbQualityCache::default(),
            counts: NormalizedAdapterCounts::default(),
            visit,
        })
    }

    fn process_frame(&mut self, frame: RecordedFrame) -> Result<(), String> {
        let archive_adsb = frame.source == RecordingSource::Adsb;
        // A new frame header is a strict receipt barrier. Drain all earlier ADS-B rows and
        // normalized cutoffs before this frame can contribute quality or phase candidates.
        self.flush_adsb_rows(frame.receipt_ns)?;
        self.flush_to(frame.receipt_ns)?;
        let decoded_archive = if archive_adsb {
            match crate::recordings::decode_ordered_adsb_frame_into(
                &frame,
                &mut self.decode_scratch,
            ) {
                Ok(decoded) => Some(decoded),
                // Preserve the legacy quarantine path for malformed rows and frames.
                Err(crate::recordings::AdapterError::InvalidField) => {
                    self.flush_adsb_rows(frame.receipt_ns)?;
                    None
                }
                Err(error) => return Err(format!("ordered ADS-B frame refused: {error:?}")),
            }
        } else {
            None
        };
        if let Some(decoded) = decoded_archive {
            let dropped = crate::recordings::account_ordered_adsb_drops(&decoded)
                .map_err(|error| format!("ADS-B drop accounting refused: {error:?}"))?;
            let (declared_rows, _, _, mut rows) = decoded.into_parts();
            self.accumulate_ordered_adsb_frame(&dropped, declared_rows)?;
            if !rows.is_empty() {
                let pending_rows = self
                    .pending_adsb_rows
                    .len()
                    .checked_add(rows.len())
                    .ok_or("ADS-B report watermark queue size overflow")?;
                if pending_rows > MAX_PENDING_NORMALIZED_EVENTS {
                    return Err("ADS-B report watermark queue capacity exceeded".into());
                }
                self.pending_adsb_frames
                    .try_reserve(1)
                    .map_err(|_| "ADS-B frame-counter allocation refused")?;
                let key = (frame.stream_index, frame.sequence, frame.byte_offset);
                if self
                    .pending_adsb_frames
                    .insert(
                        key,
                        PendingAdsbFrameCounts {
                            remaining_rows: rows.len(),
                            candidate_events: 0,
                        },
                    )
                    .is_some()
                {
                    return Err("duplicate ADS-B frame accounting identity".into());
                }
            }
            for row in rows.drain(..) {
                self.pending_adsb_rows
                    .try_reserve(1)
                    .map_err(|_| "ADS-B report watermark queue allocation refused")?;
                let arrival_order = self.pending_adsb_arrival_order;
                self.pending_adsb_arrival_order = self
                    .pending_adsb_arrival_order
                    .checked_add(1)
                    .ok_or("ADS-B report order overflow")?;
                self.pending_adsb_rows
                    .push(Reverse(PendingAdsbReport { row, arrival_order }));
            }
            self.decode_scratch.keep_rows(rows);
        } else {
            let mut input_counts = crate::recordings_reader::RecordingCounts::default();
            input_counts.total_frames = 1;
            input_counts.total_decoded_bytes = u64::try_from(frame.payload.len())
                .map_err(|_| "message payload byte count overflow")?;
            input_counts.total_bytes = input_counts.total_decoded_bytes;
            let mut isolated_archive_cache = oa_track::adsb::AdsbQualityCache::default();
            let quality_cache = if archive_adsb {
                &mut isolated_archive_cache
            } else {
                &mut self.quality_cache
            };
            let adapted =
                crate::recordings::adapt_recorded_frames_with_sequence_starts_and_quality(
                    std::slice::from_ref(&frame),
                    input_counts,
                    100_000,
                    self.centre,
                    self.sequence_starts,
                    quality_cache,
                )
                .map_err(|error| format!("normalized adapter refused message: {error:?}"))?;
            let source_index = match frame.source {
                RecordingSource::Adsb => 0,
                RecordingSource::Sfdps => 1,
            };
            self.accumulate_adaptation_counts(source_index, &adapted, adapted.counts, true)?;
            self.queue_adapted_events(
                &frame,
                &adapted.route_text,
                adapted.events.into_iter().zip(adapted.provenance),
            )?;
        }
        if archive_adsb {
            self.flush_adsb_rows(frame.receipt_ns)?;
        }
        self.flush_to(frame.receipt_ns)
    }

    fn accumulate_ordered_adsb_frame(
        &mut self,
        adapted: &crate::recordings::RecordedAdaptation,
        declared_rows: usize,
    ) -> Result<(), String> {
        let mut adapter_counts = adapted.counts;
        adapter_counts.adsb_rows_in = 0;
        self.accumulate_adaptation_counts(0, adapted, adapter_counts, true)?;
        let source_counts = self
            .counts
            .source_counts
            .get_mut(0)
            .ok_or("ADS-B source index invariant")?;
        source_counts.adsb_rows_in = source_counts
            .adsb_rows_in
            .checked_add(u64::try_from(declared_rows).map_err(|_| "ADS-B row count overflow")?)
            .ok_or("ADS-B row count overflow")?;
        Ok(())
    }

    fn accumulate_ordered_adsb_row(
        &mut self,
        adapted: &crate::recordings::RecordedAdaptation,
        frame_key: AdsbFrameKey,
    ) -> Result<(), String> {
        let mut adapter_counts = adapted.counts;
        adapter_counts.adsb_rows_in = 0;
        adapter_counts.adsb_rows_dropped = 0;
        adapter_counts.adsb_source_time_regressions = 0;
        self.accumulate_adaptation_counts(0, adapted, adapter_counts, false)?;
        let frame_counts = self
            .pending_adsb_frames
            .get_mut(&frame_key)
            .ok_or("ADS-B frame counter invariant")?;
        frame_counts.candidate_events = frame_counts
            .candidate_events
            .checked_add(adapter_counts.candidate_events_before_receipt_filter)
            .ok_or("ADS-B frame candidate count overflow")?;
        frame_counts.remaining_rows = frame_counts
            .remaining_rows
            .checked_sub(1)
            .ok_or("ADS-B frame remaining-row underflow")?;
        if frame_counts.remaining_rows == 0 {
            let candidate_events = frame_counts.candidate_events;
            self.pending_adsb_frames.remove(&frame_key);
            let source_counts = self
                .counts
                .source_counts
                .get_mut(0)
                .ok_or("ADS-B source index invariant")?;
            source_counts.max_candidate_events_per_frame = source_counts
                .max_candidate_events_per_frame
                .max(candidate_events);
        }
        Ok(())
    }

    fn accumulate_adaptation_counts(
        &mut self,
        source_index: usize,
        adapted: &crate::recordings::RecordedAdaptation,
        adapter_counts: crate::recordings::RecordedAdapterCounts,
        count_message_frame: bool,
    ) -> Result<(), String> {
        let source_counts = self
            .counts
            .source_counts
            .get_mut(source_index)
            .ok_or("normalized source index invariant")?;
        if count_message_frame {
            source_counts.message_frames = source_counts
                .message_frames
                .checked_add(1)
                .ok_or("source message-frame count overflow")?;
        }
        source_counts.candidate_events_before_receipt_filter = source_counts
            .candidate_events_before_receipt_filter
            .checked_add(adapter_counts.candidate_events_before_receipt_filter)
            .ok_or("source candidate-event count overflow")?;
        source_counts.max_candidate_events_per_frame = source_counts
            .max_candidate_events_per_frame
            .max(adapter_counts.candidate_events_before_receipt_filter);
        source_counts.quality_cache_full = source_counts
            .quality_cache_full
            .checked_add(adapter_counts.quality_cache_full)
            .ok_or("ADS-B quality-cache-full count overflow")?;
        source_counts.quarantine_rows = source_counts
            .quarantine_rows
            .checked_add(
                u64::try_from(adapted.quarantine.len())
                    .map_err(|_| "source quarantine row count overflow")?,
            )
            .ok_or("source quarantine row count overflow")?;
        for stats in &adapted.quarantine_stats {
            for (total, count) in source_counts
                .quarantine_reason_counts
                .iter_mut()
                .zip(stats.reason_counts)
            {
                *total = total
                    .checked_add(count)
                    .ok_or("source quarantine reason count overflow")?;
            }
        }
        accumulate_adapter_diagnostics(source_counts, &adapter_counts, source_index)?;
        self.counts.quarantine_rows = self
            .counts
            .quarantine_rows
            .checked_add(
                u64::try_from(adapted.quarantine.len())
                    .map_err(|_| "quarantine row count overflow")?,
            )
            .ok_or("quarantine row count overflow")?;
        self.counts.manual_handling_required = self
            .counts
            .manual_handling_required
            .checked_add(
                u64::try_from(
                    adapted
                        .quarantine
                        .iter()
                        .filter(|row| row.manual_handling_required)
                        .count(),
                )
                .map_err(|_| "manual-handling count overflow")?,
            )
            .ok_or("manual-handling count overflow")?;
        self.counts.unprocessed_frames = self
            .counts
            .unprocessed_frames
            .checked_add(adapter_counts.unprocessed_frames)
            .ok_or("unprocessed frame count overflow")?;
        Ok(())
    }

    fn queue_adapted_events(
        &mut self,
        frame: &RecordedFrame,
        texts: &crate::input::RouteTexts,
        events: impl Iterator<
            Item = (
                crate::input::NormalizedEvent,
                crate::recordings::EventProvenance,
            ),
        >,
    ) -> Result<(), String> {
        let source_index = match frame.source {
            RecordingSource::Adsb => 0,
            RecordingSource::Sfdps => 1,
        };
        let archive_adsb_window = frame.source == RecordingSource::Adsb && frame.mono_ns.is_none();
        self.queue_events(source_index, archive_adsb_window, texts, events)
    }

    fn queue_events(
        &mut self,
        source_index: usize,
        archive_adsb: bool,
        texts: &crate::input::RouteTexts,
        events: impl Iterator<
            Item = (
                crate::input::NormalizedEvent,
                crate::recordings::EventProvenance,
            ),
        >,
    ) -> Result<(), String> {
        for (event, provenance) in events {
            let sequence_index = match event.source {
                crate::input::SourceKind::Surveillance => Some(0),
                crate::input::SourceKind::Flight | crate::input::SourceKind::Route => Some(1),
                crate::input::SourceKind::Weather | crate::input::SourceKind::Adaptation => None,
            };
            if let Some(index) = sequence_index {
                let sequence_start = self
                    .sequence_starts
                    .get_mut(index)
                    .ok_or("normalized sequence source index invariant")?;
                *sequence_start = (*sequence_start).max(
                    event
                        .sequence
                        .checked_add(1)
                        .ok_or("normalized sequence overflow")?,
                );
            }
            let archive_adsb_window = archive_adsb.then_some(self.receive_window_ns).flatten();
            if let Some((start, end)) = archive_adsb_window {
                if event.source_ns < start || event.source_ns >= end {
                    let source_counts = self
                        .counts
                        .source_counts
                        .get_mut(source_index)
                        .ok_or("normalized source index invariant")?;
                    source_counts.outside_window_events = source_counts
                        .outside_window_events
                        .checked_add(1)
                        .ok_or("outside-window row count overflow")?;
                    if event.source_ns < start {
                        source_counts.adsb_warmup_events = source_counts
                            .adsb_warmup_events
                            .checked_add(1)
                            .ok_or("ADS-B warmup row count overflow")?;
                    }
                    continue;
                }
            }
            self.counts.normalized_events = self
                .counts
                .normalized_events
                .checked_add(1)
                .ok_or("normalized event count overflow")?;
            if self.counts.normalized_events > self.event_cap {
                return Err("normalized event full-day cap exceeded".into());
            }
            if self.pending_heap.len() >= MAX_PENDING_NORMALIZED_EVENTS {
                return Err("normalized watermark queue capacity exceeded".into());
            }
            self.pending_heap
                .try_reserve(1)
                .map_err(|_| "normalized watermark queue allocation refused")?;
            let arrival_order = self.pending_arrival_order;
            self.pending_arrival_order = self
                .pending_arrival_order
                .checked_add(1)
                .ok_or("normalized event order overflow")?;
            if let Some(reference) = event.kind.route_text() {
                let bytes = texts
                    .get(reference)
                    .ok_or("a route event's text is not in its adaptation")?;
                if self
                    .sequencer
                    .texts
                    .insert(event.sequence, bytes.into())
                    .is_some()
                {
                    return Err("two route events share a sequence".into());
                }
            }
            self.pending_heap.push(Reverse(PendingNormalizedEvent {
                event,
                provenance,
                arrival_order,
            }));
        }
        Ok(())
    }

    fn flush_adsb_rows(&mut self, watermark_ns: i64) -> Result<(), String> {
        while self
            .pending_adsb_rows
            .peek()
            // Keep equality pending so every stream at this receipt can join the merge first.
            .is_some_and(|Reverse(pending)| pending.row.admission_receipt_ns() < watermark_ns)
        {
            let Reverse(pending) = self
                .pending_adsb_rows
                .pop()
                .ok_or("ADS-B report watermark queue lost its head")?;
            let frame_key = pending.frame_key();
            let archive_adsb_window = pending.row.is_oaf1();
            let adapted = crate::recordings::adapt_ordered_adsb_row(
                crate::recordings::OrderedAdsbRowContext {
                    row: pending.row,
                    centre: self.centre,
                    max_events: 100_000,
                    sequence_starts: self.sequence_starts,
                    quality_cache: &mut self.quality_cache,
                },
            )
            .map_err(|error| format!("ordered ADS-B row refused: {error:?}"))?;
            self.accumulate_ordered_adsb_row(&adapted, frame_key)?;
            self.queue_events(
                0,
                archive_adsb_window,
                &adapted.route_text,
                adapted.events.into_iter().zip(adapted.provenance),
            )?;
        }
        Ok(())
    }

    fn flush_to(&mut self, watermark_ns: i64) -> Result<(), String> {
        let pending_heap = &mut self.pending_heap;
        let pending_group = &mut self.pending_group;
        let sequencer = &mut self.sequencer;
        let gate = &mut self.gate;
        let visit = &mut self.visit;
        flush_watermarked_groups(
            pending_heap,
            watermark_ns,
            pending_group,
            sequencer,
            gate,
            visit,
        )
    }

    fn finish(mut self, recording: StreamSummary) -> Result<NormalizedStreamSummary, String> {
        self.flush_adsb_rows(i64::MAX)?;
        if !self.pending_adsb_rows.is_empty() || !self.pending_adsb_frames.is_empty() {
            return Err("ADS-B report watermark state was not fully drained".into());
        }
        self.flush_to(i64::MAX)?;
        let sequencer = &mut self.sequencer;
        let visit = &mut self.visit;
        self.gate
            .finish(&mut |event, origin, _| sequencer.emit(event, origin, visit))
            .map_err(gate_error)?;
        // The DOWN and UP rows the gate wrote are normalized events of the output.
        self.counts.normalized_events = self
            .counts
            .normalized_events
            .checked_add(self.gate.synthesized())
            .ok_or("normalized event count overflow")?;
        for (source_counts, outages) in self
            .counts
            .source_counts
            .iter_mut()
            .zip(self.gate.outages())
        {
            source_counts.feed_outages = outages;
        }
        Ok(NormalizedStreamSummary {
            recording,
            normalized_events: self.counts.normalized_events,
            quarantine_rows: self.counts.quarantine_rows,
            manual_handling_required: self.counts.manual_handling_required,
            unprocessed_frames: self.counts.unprocessed_frames,
            source_counts: self.counts.source_counts,
        })
    }
}

fn gate_error(error: GateError<String>) -> String {
    match error {
        GateError::Emit(message) => message,
        GateError::Allocation => "feed outage hold allocation refused".into(),
        GateError::Capacity => "feed outage hold capacity exceeded".into(),
        GateError::Invariant => "feed outage hold invariant".into(),
    }
}

/// Output sequence numbers per source (surveillance, flight, route, weather, adaptation) and the
/// flight message being renumbered, applied in output order.
#[derive(Default)]
struct StreamSequencer {
    next: [u64; 5],
    current_message: Option<(u64, u64)>,
    /// The text of each queued route event, by the sequence the adapter gave it, until the event
    /// is emitted (events wait in the watermark queue and the feed gate, so their text waits with
    /// them, outside the adapter's per-message store).
    texts: HashMap<u64, Box<[u8]>>,
    /// The one text of the event being emitted, which the visitor reads.
    emitted: crate::input::RouteTexts,
}

impl StreamSequencer {
    fn emit(
        &mut self,
        mut event: crate::input::NormalizedEvent,
        provenance: crate::recordings::EventProvenance,
        visit: &mut impl FnMut(
            crate::input::NormalizedEvent,
            crate::recordings::EventProvenance,
            &crate::input::RouteTexts,
        ) -> Result<(), String>,
    ) -> Result<(), String> {
        self.emitted.clear();
        if let Some(reference) = event.kind.route_text_mut() {
            let bytes = self
                .texts
                .remove(&event.sequence)
                .ok_or("a route event's text was not kept")?;
            *reference = self
                .emitted
                .push(&bytes)
                .map_err(|_| "a route event's text is too long")?;
        }
        let sequence_index = match event.source {
            crate::input::SourceKind::Surveillance => 0,
            crate::input::SourceKind::Flight => 1,
            crate::input::SourceKind::Route => 2,
            crate::input::SourceKind::Weather => 3,
            crate::input::SourceKind::Adaptation => 4,
        };
        let next_sequence = self
            .next
            .get_mut(sequence_index)
            .ok_or("normalized sequence source index invariant")?;
        event.sequence = *next_sequence;
        *next_sequence = next_sequence
            .checked_add(1)
            .ok_or("normalized sequence overflow")?;
        if event.source == crate::input::SourceKind::Flight {
            event.source_message_id = match event.source_message_id {
                Some(source_message_id) => {
                    let normalized_id = match self.current_message {
                        Some((prior_id, normalized_id)) if prior_id == source_message_id => {
                            normalized_id
                        }
                        _ => {
                            self.current_message = Some((source_message_id, event.sequence));
                            event.sequence
                        }
                    };
                    Some(normalized_id)
                }
                None => {
                    self.current_message = None;
                    None
                }
            };
        } else {
            self.current_message = None;
        }
        visit(event, provenance, &self.emitted)
    }
}

fn flush_normalized_group(
    pending: &mut Vec<(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
    )>,
    sequencer: &mut StreamSequencer,
    gate: &mut FeedGate,
    visit: &mut impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
) -> Result<(), String> {
    // A group already in order is left as it is: the stable sort takes a buffer of half the
    // group each time, a block the size of the group's events, for no change.
    let key = |item: &(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
    )| (item.0.source, item.0.sequence);
    if !pending.is_sorted_by_key(key) {
        pending.sort_by_key(key);
    }
    gate.push_group(pending, &mut |event, origin, _| {
        sequencer.emit(event, origin, visit)
    })
    .map_err(gate_error)
}

fn flush_watermarked_groups(
    heap: &mut BinaryHeap<Reverse<PendingNormalizedEvent>>,
    watermark_ns: i64,
    group: &mut Vec<(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
    )>,
    sequencer: &mut StreamSequencer,
    gate: &mut FeedGate,
    visit: &mut impl FnMut(
        crate::input::NormalizedEvent,
        crate::recordings::EventProvenance,
        &crate::input::RouteTexts,
    ) -> Result<(), String>,
) -> Result<(), String> {
    while heap
        .peek()
        .is_some_and(|Reverse(next)| next.event.receipt_ns < watermark_ns)
    {
        let receipt_ns = heap
            .peek()
            .map(|Reverse(next)| next.event.receipt_ns)
            .ok_or("normalized watermark queue lost its head")?;
        group.clear();
        while heap
            .peek()
            .is_some_and(|Reverse(next)| next.event.receipt_ns == receipt_ns)
        {
            group
                .try_reserve(1)
                .map_err(|_| "normalized event group allocation refused")?;
            let Reverse(entry) = heap
                .pop()
                .ok_or("normalized watermark queue lost an event")?;
            group.push((entry.event, entry.provenance));
        }
        flush_normalized_group(group, sequencer, gate, visit)?;
    }
    Ok(())
}

/// Fixture writers shared with the session crate's runtime tests (feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
pub mod test_support;

#[cfg(test)]
mod tests {
    use super::test_support::{encoded_frame, temporary_path, write_payload_frame};
    use super::{stream_oaf_segments_in_window, RecordingSource, StreamInput};
    use crate::recordings_reader::RecordedFrame;
    use std::error::Error;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;

    fn write_frames(path: &PathBuf, times: &[i64]) -> Result<(), Box<dyn Error>> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        for (sequence, time) in times.iter().copied().enumerate() {
            file.write_all(&encoded_frame(
                1,
                0,
                u64::try_from(sequence + 1)?,
                time,
                b"synthetic",
            )?)?;
        }
        file.sync_all()?;
        Ok(())
    }

    fn write_kind_frames(
        path: &PathBuf,
        frames: &[(oa_feed::Kind, i64)],
    ) -> Result<(), Box<dyn Error>> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        for (sequence, (kind, time)) in frames.iter().copied().enumerate() {
            file.write_all(&encoded_frame(
                kind as u8,
                0,
                u64::try_from(sequence + 1)?,
                time,
                b"synthetic",
            )?)?;
        }
        file.sync_all()?;
        Ok(())
    }

    fn write_adsb_message(
        file: &mut std::fs::File,
        sequence: u64,
        source_ns: i64,
        receive_ns: i64,
    ) -> Result<(), Box<dyn Error>> {
        write_adsb_message_with_reports(file, sequence, source_ns, receive_ns, 1)
    }

    fn write_adsb_message_with_reports(
        file: &mut std::fs::File,
        sequence: u64,
        source_ns: i64,
        receive_ns: i64,
        report_count: usize,
    ) -> Result<(), Box<dyn Error>> {
        let row = crate::recordings::test_support::valid_adsb_row(
            source_ns,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let rows = vec![row; report_count];
        let frame =
            crate::recordings::test_support::adsb_frame(1, 0, sequence, receive_ns, None, 0, &rows)
                .map_err(std::io::Error::other)?;
        write_adsb_fixture(file, &frame)?;
        Ok(())
    }

    fn write_adsb_fixture(
        file: &mut std::fs::File,
        frame: &RecordedFrame,
    ) -> Result<(), Box<dyn Error>> {
        let bytes = crate::recordings::test_support::encode_adsb_frame(frame)
            .map_err(std::io::Error::other)?;
        file.write_all(&bytes)?;
        Ok(())
    }

    fn write_adsb_fixture_stream(
        path: &PathBuf,
        frames: &[RecordedFrame],
    ) -> Result<(), Box<dyn Error>> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        for frame in frames {
            write_adsb_fixture(&mut file, frame)?;
        }
        file.sync_all()?;
        Ok(())
    }

    fn normalized_fixture(
        path: &PathBuf,
    ) -> Result<Vec<crate::input::NormalizedEvent>, Box<dyn Error>> {
        normalized_fixtures(std::slice::from_ref(path))
    }

    fn normalized_fixtures(
        paths: &[PathBuf],
    ) -> Result<Vec<crate::input::NormalizedEvent>, Box<dyn Error>> {
        let inputs = paths
            .iter()
            .map(|path| StreamInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            })
            .collect::<Vec<_>>();
        let mut events = Vec::new();
        super::stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
            events.push(event);
            Ok(())
        })?;
        Ok(events)
    }

    // Kills reverting the strict earlier-header preflush: the full old queue must drain before
    // the next frame contributes its first decoded report.
    // REQ: OA-RPL-037
    #[test]
    fn next_archive_header_drains_full_earlier_row_queue_before_admission() -> Result<(), String> {
        let base = 1_893_456_780_000_000_000i64;
        let window_start = base + 100;
        let old_row = crate::recordings::test_support::valid_adsb_row(
            base + 50,
            0x123456,
            410_000_000,
            -870_000_000,
        );
        let old_frame =
            crate::recordings::test_support::adsb_frame(1, 0, 1, base + 50, None, 0, &[old_row])
                .map_err(|error| format!("old queue seed frame refused: {error}"))?;
        let decoded = crate::recordings::decode_ordered_adsb_frame(&old_frame)
            .map_err(|error| format!("old queue seed row refused: {error:?}"))?;
        let (_, _, _, decoded_rows) = decoded.into_parts();
        let queued_row = *decoded_rows
            .first()
            .ok_or("old queue seed did not decode a report")?;
        let frame_key = (
            queued_row.stream_index(),
            queued_row.frame_sequence(),
            queued_row.byte_offset(),
        );
        let mut state = super::NormalizedStreamState::new(
            Some((window_start, window_start + 1_000_000_000)),
            *b"ZAU1",
            |_, _, _| Ok(()),
        )?;
        state
            .pending_adsb_rows
            .try_reserve(super::MAX_PENDING_NORMALIZED_EVENTS)
            .map_err(|_| "full queue allocation refused")?;
        assert!(state
            .pending_adsb_frames
            .insert(
                frame_key,
                super::PendingAdsbFrameCounts {
                    remaining_rows: super::MAX_PENDING_NORMALIZED_EVENTS,
                    candidate_events: 0,
                },
            )
            .is_none());
        for order in 0..super::MAX_PENDING_NORMALIZED_EVENTS {
            state
                .pending_adsb_rows
                .push(std::cmp::Reverse(super::PendingAdsbReport {
                    row: queued_row,
                    arrival_order: u64::try_from(order)
                        .map_err(|_| "synthetic arrival ordinal overflow")?,
                }));
        }
        assert_eq!(
            state.pending_adsb_rows.len(),
            super::MAX_PENDING_NORMALIZED_EVENTS
        );

        let next_source_ns = window_start + 1;
        let next_row = crate::recordings::test_support::valid_adsb_row(
            next_source_ns,
            0x123457,
            410_000_000,
            -870_000_000,
        );
        let next_frame = crate::recordings::test_support::adsb_frame(
            1,
            0,
            2,
            next_source_ns,
            None,
            16_384,
            &[next_row],
        )
        .map_err(|error| format!("next frame refused: {error}"))?;
        state.process_frame(next_frame)?;

        assert_eq!(state.pending_adsb_rows.len(), 1);
        assert_eq!(state.pending_adsb_frames.len(), 1);
        assert!(state.pending_adsb_frames.contains_key(&(0, 2, 16_384)));
        assert_eq!(
            state
                .pending_adsb_rows
                .peek()
                .map(|queued| queued.0.row.frame_sequence()),
            Some(2)
        );
        Ok(())
    }

    fn write_adsb_row(
        file: &mut std::fs::File,
        sequence: u64,
        row: &oa_adsb::Row,
    ) -> Result<(), Box<dyn Error>> {
        write_adsb_rows_with_header(file, 1, sequence, row.time_ns, None, &[row])
    }

    fn write_adsb_rows(
        file: &mut std::fs::File,
        sequence: u64,
        rows: &[&oa_adsb::Row],
    ) -> Result<(), Box<dyn Error>> {
        let first = rows
            .first()
            .ok_or_else(|| std::io::Error::other("synthetic ADS-B frame needs a report"))?;
        write_adsb_rows_with_header(file, 1, sequence, first.time_ns, None, rows)
    }

    fn write_adsb_rows_with_header(
        file: &mut std::fs::File,
        version: u8,
        sequence: u64,
        header_ns: i64,
        mono_ns: Option<u64>,
        rows: &[&oa_adsb::Row],
    ) -> Result<(), Box<dyn Error>> {
        let rows = rows.iter().map(|row| **row).collect::<Vec<_>>();
        let fixture = crate::recordings::test_support::adsb_frame(
            version, 0, sequence, header_ns, mono_ns, 0, &rows,
        )
        .map_err(std::io::Error::other)?;
        write_adsb_fixture(file, &fixture)
    }

    fn write_adsb_oaf2_rows(
        file: &mut std::fs::File,
        sequence: u64,
        header_ns: i64,
        mono_ns: u64,
        rows: &[&oa_adsb::Row],
    ) -> Result<(), Box<dyn Error>> {
        write_adsb_rows_with_header(file, 2, sequence, header_ns, Some(mono_ns), rows)
    }

    fn assert_session_receipt_roundtrip(
        events: &[crate::input::NormalizedEvent],
        expected: &[(i64, i64, u64)],
    ) -> Result<(), Box<dyn Error>> {
        use crate::session::{
            flush_receipt_group, push_event, session_cursor_new_with_profile_limits,
        };

        let serialized = crate::recordings::serialize_recorded_events(events).map_err(|error| {
            std::io::Error::other(format!("serialize normalized rows: {error:?}"))
        })?;
        let reparsed: Vec<_> = serialized
            .lines()
            .skip(1)
            .map(crate::input::parse_event_line)
            .collect::<Result<_, _>>()
            .map_err(|error| std::io::Error::other(format!("parse normalized row: {error:?}")))?;
        assert_eq!(reparsed, events);
        let mut cursor =
            session_cursor_new_with_profile_limits(16, crate::session::MAX_EVENTS_PER_RECEIPT)
                .map_err(|error| std::io::Error::other(format!("cursor init: {error:?}")))?;
        let mut completed = Vec::new();
        for event in reparsed {
            if let Some(batch) = push_event(&mut cursor, event).map_err(|error| {
                std::io::Error::other(format!("session rejected event: {error:?}"))
            })? {
                completed.push(batch);
            }
        }
        if let Some(batch) = flush_receipt_group(&mut cursor)
            .map_err(|error| std::io::Error::other(format!("session flush: {error:?}")))?
        {
            completed.push(batch);
        }
        let completed_rows: Vec<_> = completed
            .iter()
            .flat_map(|batch| {
                batch
                    .events
                    .iter()
                    .map(|event| (batch.receipt_ns, event.source_ns, event.sequence))
            })
            .collect();
        assert_eq!(completed_rows, expected);
        Ok(())
    }

    // REQ: OA-MIG-415
    #[test]
    fn bounded_segment_merge_streams_messages_in_receipt_order() -> Result<(), Box<dyn Error>> {
        let adsb = temporary_path("merge_adsb")?;
        let sfdps = temporary_path("merge_sfdps")?;
        write_frames(&adsb, &[3_000_000_000, 5_000_000_000])?;
        write_frames(&sfdps, &[4_000_000_000])?;
        let inputs = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: adsb.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps.clone(),
            },
        ];
        let mut seen = Vec::new();
        let summary = stream_oaf_segments_in_window(&inputs, None, |frame| {
            seen.push((frame.source, frame.receipt_ns));
            Ok(())
        });
        let _ = fs::remove_file(&adsb);
        let _ = fs::remove_file(&sfdps);
        let summary = summary?;
        assert_eq!(
            seen,
            vec![
                (RecordingSource::Adsb, 3_000_000_000),
                (RecordingSource::Sfdps, 4_000_000_000),
                (RecordingSource::Adsb, 5_000_000_000),
            ]
        );
        assert_eq!(summary.counts.frames, 3);
        assert_eq!(summary.counts.messages, 3);
        assert_eq!(summary.streams.len(), 2);
        Ok(())
    }

    // REQ: OA-MIG-415
    #[test]
    fn nonmonotone_segment_refuses_before_claiming_full_stream() -> Result<(), Box<dyn Error>> {
        let path = temporary_path("nonmonotone")?;
        write_frames(&path, &[5_000_000_000, 4_000_000_000])?;
        let input = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let result = stream_oaf_segments_in_window(&input, None, |_| Ok(()));
        let _ = fs::remove_file(&path);
        assert!(result.is_err());
        Ok(())
    }

    // REQ: OA-MIG-415
    #[test]
    fn declared_window_counts_and_skips_physical_prefix_and_suffix() -> Result<(), Box<dyn Error>> {
        let start = 1_800_000_000_000_000_000i64;
        let end = start + 10_000_000_000;
        let path = temporary_path("window")?;
        let sfdps_path = temporary_path("window_sfdps")?;
        write_frames(
            &path,
            &[start - 1_000_000_000, start, end - 1_000_000_000, end],
        )?;
        write_frames(&sfdps_path, &[start])?;
        let input = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps_path.clone(),
            },
        ];
        let mut seen = 0u64;
        let accepted = stream_oaf_segments_in_window(&input, Some((start, end)), |_| {
            seen += 1;
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&sfdps_path);
        let accepted = accepted?;
        let expected_normalized_messages = [
            (RecordingSource::Adsb, start - 1_000_000_000),
            (RecordingSource::Adsb, start),
            (RecordingSource::Adsb, end - 1_000_000_000),
            (RecordingSource::Adsb, end),
            (RecordingSource::Sfdps, start),
        ]
        .into_iter()
        .filter(|(source, receipt_ns)| {
            *source == RecordingSource::Sfdps
                || (*source == RecordingSource::Adsb && *receipt_ns < end)
        })
        .count();
        assert_eq!(
            accepted.counts.messages,
            u64::try_from(expected_normalized_messages)?
        );
        assert_eq!(accepted.counts.frames, 5);
        assert_eq!(accepted.counts.outside_window_frames, 2);
        assert_eq!(accepted.counts.outside_window_messages, 2);
        assert_eq!(accepted.counts.adsb_warmup_frames, 1);
        assert_eq!(seen, accepted.counts.messages);
        let adsb_digest = accepted
            .streams
            .iter()
            .find(|stream| stream.source == RecordingSource::Adsb)
            .ok_or("ADSB digest missing")?;
        assert_eq!(adsb_digest.first_frame_receive_ns, Some(start));
        assert_eq!(adsb_digest.last_frame_receive_ns, Some(end - 1_000_000_000));
        assert!(stream_oaf_segments_in_window(&input, Some((end, start)), |_| Ok(())).is_err());
        Ok(())
    }

    // Derivation: a flight message of the SFDPS feed with a filed route text is streamed with its
    // route item; the item's text is the one the message gave, and is read back from the store
    // that goes with the event when it is visited, whatever happened to other events between its
    // queueing and its emission. The window is by receive time and the message was sent 1.25 s
    // before it was received, so an SFDPS event whose source time is before the window start is
    // still inside (only an archive ADS-B window cuts by source time).
    // REQ: OA-FLT-073
    #[test]
    fn a_route_text_of_a_flight_message_is_streamed_with_its_event_inside_a_receive_window(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use crate::input::{EventKind, SourceKind};

        let xml = r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><flightIdentification aircraftIdentification="ABC123"/><aircraftDescription aircraftAddress="ABCDEF"/><agreed><route nasRouteText="KAAA..FIXA..KBBB"/></agreed><controllingUnit unitIdentifier="ZXX" sectorIdentifier="03"/></flight></message></ns5:MessageCollection>"#;
        let receipt_ns = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:07.250Z")
            .ok_or("synthetic receipt time")?
            * 1_000_000;
        let path = temporary_path("route_text")?;
        write_payload_frame(&path, oa_feed::Kind::Message, 1, receipt_ns, xml.as_bytes())?;
        let adsb_path = temporary_path("route_text_adsb")?;
        let mut adsb = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&adsb_path)?;
        write_adsb_message(&mut adsb, 1, receipt_ns, receipt_ns)?;
        adsb.sync_all()?;
        drop(adsb);
        let inputs = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: adsb_path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: path.clone(),
            },
        ];
        let window = Some((receipt_ns - 500_000_000, receipt_ns + 1_000_000_000));
        let mut seen = Vec::new();
        let result = stream_normalized_events(&inputs, window, *b"ZAU1", |event, _, texts| {
            if let EventKind::FiledRoute { text, .. } = event.kind {
                seen.push((
                    event.source,
                    event.source_ns,
                    texts.get(text).map(<[u8]>::to_vec),
                ));
            }
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&adsb_path);
        let summary = result?;
        assert_eq!(summary.source_counts[1].outside_window_events, 0);
        let [(source, source_ns, text)] = seen.as_slice() else {
            return Err("one route item expected".into());
        };
        assert_eq!(*source, SourceKind::Route);
        assert!(*source_ns < receipt_ns - 500_000_000);
        assert_eq!(text.as_deref(), Some(&b"KAAA..FIXA..KBBB"[..]));
        Ok(())
    }

    // REQ: OA-MIG-415
    #[test]
    fn normalized_stream_carries_sequences_and_exact_receive_provenance(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("normalized")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let source_ns = 1_893_456_780_000_000_000i64;
        let first_receive_ns = source_ns;
        let second_receive_ns = source_ns + 1_000_000_000;
        write_adsb_message(&mut file, 1, source_ns, first_receive_ns)?;
        write_adsb_message(&mut file, 2, source_ns + 1_000_000_000, second_receive_ns)?;
        file.sync_all()?;
        drop(file);
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut events = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, provenance, _| {
            events.push((
                event.sequence,
                event.receipt_ns,
                provenance.input_receipt_ns,
            ));
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;
        assert_eq!(summary.recording.counts.messages, 2);
        assert_eq!(summary.normalized_events, events.len() as u64);
        assert_eq!(events.len(), 2);
        let (first, second) = events
            .split_first()
            .and_then(|(first, tail)| tail.first().map(|second| (first, second)))
            .ok_or("synthetic normalized stream omitted expected events")?;
        assert!(first.0 < second.0);
        assert_eq!(first.1, source_ns);
        assert_eq!(second.1, second_receive_ns);
        assert_eq!(first.2, first_receive_ns);
        assert_eq!(second.2, second_receive_ns);
        Ok(())
    }

    #[test]
    fn archive_adsb_window_uses_row_time_and_prestart_frames_warm_quality(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("adsb_warmup_window")?;
        let sfdps_path = temporary_path("adsb_warmup_window_sfdps")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let start_ns = 1_893_456_780_000_000_000i64;
        let end_ns = start_ns + 20_000_000_000;
        let first = crate::recordings::test_support::valid_adsb_row(
            start_ns - 1_000_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let mut in_window = oa_adsb::Row {
            time_ns: start_ns + 1_000_000_000,
            ..first
        };
        in_window.nac_p = oa_adsb::NONE_U8;
        in_window.nic = oa_adsb::NONE_U8;
        in_window.sil = oa_adsb::NONE_U8;
        in_window.version = oa_adsb::NONE_U8;
        in_window.nac_v = oa_adsb::NONE_U8;
        write_adsb_row(&mut file, 1, &first)?;
        write_adsb_row(&mut file, 2, &in_window)?;
        file.sync_all()?;
        drop(file);

        write_kind_frames(&sfdps_path, &[(oa_feed::Kind::Status, start_ns)])?;
        let inputs = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps_path.clone(),
            },
        ];
        let mut source_times = Vec::new();
        let result = stream_normalized_events(
            &inputs,
            Some((start_ns, end_ns)),
            *b"ZAU1",
            |event, _, _| {
                source_times.push(event.source_ns);
                Ok(())
            },
        );
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&sfdps_path);
        let summary = result?;
        assert_eq!(source_times, vec![start_ns + 1_000_000_000]);
        assert_eq!(summary.normalized_events, 1);
        assert_eq!(summary.recording.counts.adsb_warmup_frames, 1);
        assert_eq!(summary.source_counts[0].adsb_warmup_events, 1);
        assert_eq!(summary.source_counts[0].outside_window_events, 1);
        assert_eq!(summary.quarantine_rows, 0);
        Ok(())
    }

    // Kills mutation: a report at exactly the start of the receive window is counted as outside
    // it (`event.source_ns < start` made `<=` in `queue_events`). The window is half-open: its
    // start is in, so the report at the start is delivered and only the one before it is a
    // warm-up report.
    //
    // Equivalent, not killed: `if event.source_ns < start` made `<=` for the warm-up count. It
    // is reached only for a report outside the window, `source_ns < start || source_ns >= end`,
    // and a report at exactly `start` is outside only if `start >= end`, which the entry of
    // `stream_oaf_segments_limited` refuses ("invalid H2 receive-time window", tested below). For
    // every window that gets this far the two comparisons give the same count.
    // REQ: OA-REG-097
    #[test]
    fn an_archive_report_at_exactly_the_window_start_is_in_the_window() -> Result<(), Box<dyn Error>>
    {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("adsb_window_start")?;
        let sfdps_path = temporary_path("adsb_window_start_sfdps")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let start_ns = 1_893_456_780_000_000_000i64;
        let end_ns = start_ns + 20_000_000_000;
        let before = crate::recordings::test_support::valid_adsb_row(
            start_ns - 1_000_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let mut at_start = oa_adsb::Row {
            time_ns: start_ns,
            ..before
        };
        at_start.nac_p = oa_adsb::NONE_U8;
        at_start.nic = oa_adsb::NONE_U8;
        at_start.sil = oa_adsb::NONE_U8;
        at_start.version = oa_adsb::NONE_U8;
        at_start.nac_v = oa_adsb::NONE_U8;
        write_adsb_row(&mut file, 1, &before)?;
        write_adsb_row(&mut file, 2, &at_start)?;
        file.sync_all()?;
        drop(file);

        write_kind_frames(&sfdps_path, &[(oa_feed::Kind::Status, start_ns)])?;
        let inputs = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps_path.clone(),
            },
        ];
        let mut source_times = Vec::new();
        let result = stream_normalized_events(
            &inputs,
            Some((start_ns, end_ns)),
            *b"ZAU1",
            |event, _, _| {
                source_times.push(event.source_ns);
                Ok(())
            },
        );
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&sfdps_path);
        let summary = result?;
        assert_eq!(source_times, vec![start_ns]);
        assert_eq!(summary.normalized_events, 1);
        assert_eq!(summary.source_counts[0].adsb_warmup_events, 1);
        assert_eq!(summary.source_counts[0].outside_window_events, 1);
        Ok(())
    }

    /// Two input streams of the given sources that are not there: a run that gets past the
    /// checks of the request fails on the open, and one that does not names the check.
    fn run_missing_inputs(sources: &[RecordingSource], window: Option<(i64, i64)>) -> String {
        let inputs = sources
            .iter()
            .enumerate()
            .map(|(i, source)| StreamInput {
                source: *source,
                path: PathBuf::from(format!("/nonexistent-root/open/stream-{i}.oaf")),
            })
            .collect::<Vec<_>>();
        super::stream_oaf_segments_limited(&inputs, window, super::H2_LIMITS, |_| Ok(()))
            .err()
            .unwrap_or_default()
    }

    // Derivation: a receive window is held to a start of at least 0 and an end after the start.
    // -1 is refused (so `start < 0` is not `start == 0` and the two conditions are joined by
    // `||`: with `&&`, a start of -1 with an end of 10 gets through); 0 is not (so the bound is
    // `<` and not `<=`); an empty window (5, 5) and a backwards one (10, 5) are refused (so
    // `start >= end` is kept, and `||` is `||` again: with `&&` (5, 5) gets through). A window that
    // passes the check fails on the open of the missing files.
    //
    // Kills mutations: `||` made `&&`, and `<` made `==` or `<=`, in the window check of
    // `stream_oaf_segments_limited`.
    // REQ: OA-REG-097
    #[test]
    fn a_receive_window_must_start_at_zero_or_later_and_end_after_it() {
        let both = [RecordingSource::Adsb, RecordingSource::Sfdps];
        let refused = "invalid H2 receive-time window";
        for window in [(-1, 10), (5, 5), (10, 5), (-1, -1)] {
            let error = run_missing_inputs(&both, Some(window));
            assert!(error.contains(refused), "{window:?}: {error}");
        }
        for window in [(0, 1), (0, 10), (5, 6)] {
            let error = run_missing_inputs(&both, Some(window));
            assert!(!error.contains(refused), "{window:?}: {error}");
            assert!(
                error.contains("guarded input refused"),
                "{window:?}: {error}"
            );
        }
    }

    // Derivation: a receive window needs both an ADS-B and an SFDPS stream. ADS-B alone and SFDPS
    // alone are each refused, so each of the two `any` tests is for its own source (`==` made `!=`
    // lets SFDPS alone, or ADS-B alone, through) and the two are joined by `||` (`&&` lets either
    // alone through, as only both missing would be refused). Both present is not refused, and
    // without a window the general-purpose read takes one source alone.
    //
    // Kills mutations: `==` made `!=` in either source test, and `||` made `&&`, in the
    // partition check of `stream_oaf_segments_limited`.
    // REQ: OA-REG-097
    #[test]
    fn a_receive_window_needs_both_an_adsb_and_an_sfdps_stream() {
        use RecordingSource::{Adsb, Sfdps};
        let window = Some((0, 10));
        let refused = "requires both ADS-B and SFDPS streams";
        for sources in [
            vec![Adsb],
            vec![Sfdps],
            vec![Adsb, Adsb],
            vec![Sfdps, Sfdps],
        ] {
            let error = run_missing_inputs(&sources, window);
            assert!(error.contains(refused), "{sources:?}: {error}");
        }
        for sources in [vec![Adsb, Sfdps], vec![Sfdps, Adsb]] {
            let error = run_missing_inputs(&sources, window);
            assert!(!error.contains(refused), "{sources:?}: {error}");
        }
        for sources in [vec![Adsb], vec![Sfdps]] {
            let error = run_missing_inputs(&sources, None);
            assert!(!error.contains(refused), "{sources:?}: {error}");
        }
    }

    // Equivalent, not killed: `key < prior` made `<=` where the merge picks the next frame
    // (`stream_oaf_segments_limited`). The key is (receipt time, stream index, sequence, source,
    // byte offset), and no two open streams have the same stream index, so two heads never have
    // equal keys: `<` and `<=` pick the same head.

    /// A stream of two ADS-B messages, a second apart: its size on disk and its two events.
    fn two_message_stream(name: &str) -> Result<(PathBuf, u64), Box<dyn Error>> {
        let path = temporary_path(name)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let source_ns = 1_893_456_780_000_000_000i64;
        write_adsb_message(&mut file, 1, source_ns, source_ns)?;
        write_adsb_message(
            &mut file,
            2,
            source_ns + 1_000_000_000,
            source_ns + 1_000_000_000,
        )?;
        file.sync_all()?;
        let len = fs::metadata(&path)?.len();
        Ok((path, len))
    }

    // Derivation: the two-message stream gives two events. The input is read to its end before the
    // normalizer hands on the events it still holds, so the end is signalled once, with the whole
    // input read and no more events given than at the end.
    //
    // Kills mutation: `input_end` not called, called twice, or called after the held events.
    // REQ: OA-REG-097
    #[test]
    fn the_end_of_the_input_is_signalled_once_before_the_held_events_are_handed_on(
    ) -> Result<(), Box<dyn Error>> {
        let (path, _) = two_message_stream("end-signal")?;
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let seen = std::cell::Cell::new(0_u64);
        let (ends, at_end) = (std::cell::Cell::new(0_u32), std::cell::Cell::new(u64::MAX));
        let summary = super::stream_normalized_events_days_marked(
            &inputs,
            None,
            *b"ZAU1",
            1,
            |_, _, _| {
                seen.set(seen.get() + 1);
                Ok(())
            },
            || {
                ends.set(ends.get() + 1);
                at_end.set(seen.get());
            },
        );
        let _ = fs::remove_file(&path);
        assert_eq!(summary?.normalized_events, 2);
        assert_eq!(ends.get(), 1);
        assert!(
            at_end.get() < seen.get(),
            "{} of {}",
            at_end.get(),
            seen.get()
        );
        Ok(())
    }

    // Derivation: the stream above is `len` bytes and gives 2 normalized events. A physical cap
    // of exactly `len` holds it, because the cap is on a total over the cap, and a cap of one
    // byte less refuses it before reading: `>` becomes `==` (a stream over the cap passes) or
    // `>=` (a stream at the cap is refused) and each fails one of the two runs below. The same
    // cap on the events is 2 to hold the 2 and 1 to refuse them.
    // REQ: OA-REG-097
    #[test]
    fn the_physical_and_event_caps_hold_exactly_what_they_name_and_refuse_one_more(
    ) -> Result<(), Box<dyn Error>> {
        use super::{stream_normalized_events_limited, Limits, H2_LIMITS};
        let (path, len) = two_message_stream("caps-at-the-edge")?;
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let run = |physical_bytes: u64, event_cap: u64| {
            stream_normalized_events_limited(
                &inputs,
                None,
                *b"ZAU1",
                Limits {
                    physical_bytes,
                    ..H2_LIMITS
                },
                event_cap,
                |_, _, _| Ok(()),
                || {},
            )
        };
        let at = run(len, 2);
        let under = run(len - 1, 2);
        let over_events = run(len, 1);
        let _ = fs::remove_file(&path);
        assert_eq!(at?.normalized_events, 2);
        let under = under
            .err()
            .ok_or("a stream over the physical cap was read")?;
        assert!(
            under.contains("physical input cap exceeded before reading"),
            "{under}"
        );
        let over_events = over_events.err().ok_or("events over the cap were taken")?;
        assert!(
            over_events.contains("normalized event full-day cap exceeded"),
            "{over_events}"
        );
        Ok(())
    }

    // Derivation: the number of input streams is held to 1 through 32. None is refused by count,
    // because a read of nothing has no stream to order; 33 and 34 are refused by count, over the
    // bound; 1 and 32 are not refused by count, so the bound is `>` and not `>=`. `||` to `&&`
    // lets none through (none and over 32 are never both true), and `>` to `==` lets 34 through,
    // which the runs of 0 and 34 show. The 1 and the 32 are missing files, so they fail on the
    // open and not on the count.
    // REQ: OA-REG-097
    #[test]
    fn the_number_of_input_streams_is_held_to_one_through_thirty_two() {
        use super::{stream_oaf_segments_limited, H2_LIMITS, MAX_H2_INPUT_STREAMS};
        let inputs = |n: usize| {
            (0..n)
                .map(|i| StreamInput {
                    source: RecordingSource::Adsb,
                    path: PathBuf::from(format!("/nonexistent-root/open/stream-{i}.oaf")),
                })
                .collect::<Vec<_>>()
        };
        let run = |n: usize| stream_oaf_segments_limited(&inputs(n), None, H2_LIMITS, |_| Ok(()));
        let counted = "input stream count outside fixed bounds";
        for n in [0, MAX_H2_INPUT_STREAMS + 1, MAX_H2_INPUT_STREAMS + 2] {
            let error = run(n).err().unwrap_or_default();
            assert!(error.contains(counted), "{n} streams: {error}");
        }
        for n in [1, MAX_H2_INPUT_STREAMS] {
            let error = run(n).err().unwrap_or_default();
            assert!(!error.contains(counted), "{n} streams: {error}");
            assert!(
                error.contains("guarded input refused"),
                "{n} streams: {error}"
            );
        }
    }

    // Derivation: a session of three consecutive days has three times the room of one day in every
    // cap, and none or one day is one day's room, so a long session is not ended by the cap of a
    // single day. One day is the 16 GiB, 64 GiB, 20 million frames and 128 Gi work units of the
    // constants, and 10 million normalized events.
    // REQ: OA-REG-097
    #[test]
    fn a_session_of_several_days_has_the_caps_of_one_day_for_each() {
        use super::{Limits, H2_LIMITS, NORMALIZED_EVENTS_PER_DAY};
        let three = H2_LIMITS.for_days(3);
        assert_eq!(three.physical_bytes, 3 * 16 * 1024 * 1024 * 1024);
        assert_eq!(three.expanded_bytes, 3 * 64 * 1024 * 1024 * 1024);
        assert_eq!(three.frames, 60_000_000);
        assert_eq!(three.work_units, 3 * 128 * 1024 * 1024 * 1024);
        let one: Limits = H2_LIMITS;
        assert_eq!(H2_LIMITS.for_days(1), one);
        assert_eq!(H2_LIMITS.for_days(0), one);
        assert_eq!(NORMALIZED_EVENTS_PER_DAY, 10_000_000);
    }

    // Kills assigning normalized sequence numbers before overlapping OAF1 rows cross the global
    // header watermark; the existing session roundtrip verifies the resulting order.
    // REQ: OA-RPL-037
    #[test]
    fn oaf1_nonwindow_interleaving_publishes_monotone_final_sequences() -> Result<(), Box<dyn Error>>
    {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("adsb_issue_watermark")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let base = 1_893_456_780_000_000_000i64;
        let first = crate::recordings::test_support::valid_adsb_row(
            base + 100_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let later_in_first_frame = oa_adsb::Row {
            icao: 0x123456,
            time_ns: base + 2_100_000_000,
            ..first
        };
        let middle_frame_row = oa_adsb::Row {
            icao: 0x234567,
            time_ns: base + 1_100_000_000,
            ..first
        };
        write_adsb_rows(&mut file, 1, &[&first, &later_in_first_frame])?;
        write_adsb_row(&mut file, 2, &middle_frame_row)?;
        file.sync_all()?;
        drop(file);

        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut observed = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, provenance, _| {
            observed.push((
                event,
                event.source_message_id,
                provenance.frame_sequence,
                provenance.input_receipt_ns,
                provenance.emitted_item_ordinal,
            ));
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;
        let normalized_events: Vec<_> = observed.iter().map(|entry| entry.0).collect();
        assert_eq!(summary.normalized_events, 3);
        assert_eq!(normalized_events.len(), 3);
        let observed_rows: Vec<_> = observed
            .iter()
            .map(
                |(event, source_message_id, frame_sequence, input_receipt_ns, ordinal)| {
                    (
                        event.receipt_ns,
                        event.source_ns,
                        event.sequence,
                        *source_message_id,
                        *frame_sequence,
                        *input_receipt_ns,
                        *ordinal,
                    )
                },
            )
            .collect();
        assert_eq!(
            observed_rows,
            vec![
                (
                    base + 1_000_000_000,
                    base + 100_000_000,
                    0,
                    None,
                    1,
                    base + 100_000_000,
                    0,
                ),
                (
                    base + 2_000_000_000,
                    base + 1_100_000_000,
                    1,
                    None,
                    2,
                    base + 1_100_000_000,
                    0,
                ),
                (
                    base + 3_000_000_000,
                    base + 2_100_000_000,
                    2,
                    None,
                    1,
                    base + 100_000_000,
                    1,
                ),
            ]
        );
        let expected_session_rows = [
            (base + 1_000_000_000, base + 100_000_000, 0),
            (base + 2_000_000_000, base + 1_100_000_000, 1),
            (base + 3_000_000_000, base + 2_100_000_000, 2),
        ];
        assert_session_receipt_roundtrip(&normalized_events, &expected_session_rows)?;
        Ok(())
    }

    // Kills aborting normalized import when an OAF1 row follows its lower-bound header and
    // substituting the rounded issue cutoff for the per-row raw admission clock.
    // REQ: OA-RPL-037
    #[test]
    fn oaf1_header_lower_bound_ground_row_imports_and_keeps_header_provenance(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("oaf1_ground_after_header")?;
        let header_ns = 1_893_456_780_000_000_000i64;
        let position = crate::recordings::test_support::valid_adsb_row(
            header_ns,
            0x123456,
            419_000_000,
            -873_000_000,
        );
        let ground = oa_adsb::Row {
            flags: oa_adsb::F_GROUND,
            baro_alt_ft: oa_adsb::NONE_I32,
            gs_dkt: 100,
            ..crate::recordings::test_support::valid_adsb_row(
                header_ns + 200_000_000,
                0xABCDEF,
                0,
                0,
            )
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        write_adsb_rows(&mut file, 1, &[&position, &ground])?;
        file.sync_all()?;
        drop(file);

        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut observed = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, provenance, _| {
            observed.push((event, provenance));
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;

        assert_eq!(summary.normalized_events, 2);
        assert_eq!(observed.len(), 2);
        let first = observed
            .first()
            .ok_or_else(|| std::io::Error::other("first normalized row is missing"))?;
        let second = observed
            .get(1)
            .ok_or_else(|| std::io::Error::other("second normalized row is missing"))?;
        assert_eq!(first.0.source_ns, header_ns);
        assert_eq!(first.0.input_receipt_ns, header_ns);
        assert_eq!(first.0.sequence, 0);
        assert!(matches!(
            first.0.kind,
            crate::input::EventKind::Position { .. }
        ));
        assert_eq!(first.1.input_receipt_ns, header_ns);
        assert_eq!(first.1.emitted_item_ordinal, 0);
        assert_eq!(second.0.source_ns, header_ns + 200_000_000);
        assert_eq!(second.0.input_receipt_ns, header_ns + 200_000_000);
        assert_eq!(second.0.sequence, 1);
        assert_eq!(second.0.kind, crate::input::EventKind::Ground);
        assert_eq!(second.1.input_receipt_ns, header_ns);
        assert_eq!(second.1.emitted_item_ordinal, 1);

        let events: Vec<_> = observed.iter().map(|(event, _)| *event).collect();
        let serialized =
            crate::recordings::serialize_recorded_events(&events).map_err(|error| {
                std::io::Error::other(format!("serialize imported ADS-B rows: {error:?}"))
            })?;
        let reparsed = serialized
            .lines()
            .skip(1)
            .map(crate::input::parse_event_line)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                std::io::Error::other(format!("parse imported ADS-B rows: {error:?}"))
            })?;
        assert_eq!(reparsed, events);
        Ok(())
    }

    #[test]
    fn archive_quality_uses_report_order_across_overlapping_frames() -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("adsb_quality_source_order")?;
        let prefix_path = temporary_path("adsb_quality_source_order_prefix")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let base = 1_893_456_780_000_000_000i64;
        let without_quality = |time_ns| {
            let mut row = crate::recordings::test_support::valid_adsb_row(
                time_ns,
                0xABCDEF,
                419_000_000,
                -873_000_000,
            );
            row.nic = oa_adsb::NONE_U8;
            row.nac_p = oa_adsb::NONE_U8;
            row.nac_v = oa_adsb::NONE_U8;
            row.sil = oa_adsb::NONE_U8;
            row.version = oa_adsb::NONE_U8;
            row
        };
        let first = without_quality(base + 100_000_000);
        let mut ground = without_quality(base);
        ground.flags |= oa_adsb::F_GROUND;
        ground.baro_alt_ft = oa_adsb::NONE_I32;
        ground.gs_dkt = 100;
        let future_quality = oa_adsb::Row {
            time_ns: base + 1_900_000_000,
            nic: 8,
            nac_p: 9,
            nac_v: 2,
            sil: 3,
            version: 2,
            ..first
        };
        let middle = without_quality(base + 1_100_000_000);
        write_adsb_rows(&mut file, 1, &[&ground, &first, &future_quality])?;
        write_adsb_row(&mut file, 2, &middle)?;
        file.sync_all()?;
        drop(file);

        let mut prefix_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&prefix_path)?;
        write_adsb_rows(&mut prefix_file, 1, &[&ground, &first])?;
        prefix_file.sync_all()?;
        drop(prefix_file);

        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut events = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
            events.push(event);
            Ok(())
        });
        let prefix_inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: prefix_path.clone(),
        }];
        let mut prefix_events = Vec::new();
        let prefix_result =
            stream_normalized_events(&prefix_inputs, None, *b"ZAU1", |event, _, _| {
                prefix_events.push(event);
                Ok(())
            });
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&prefix_path);
        let summary = result?;
        let _prefix_summary = prefix_result?;
        assert_eq!(summary.normalized_events, events.len() as u64);
        // The rows received by 1 s are the ground row and the first report; the later report
        // that carries quality (received at 2 s) cannot change them.
        let cutoff = base + 1_000_000_000;
        let received_prefix: Vec<_> = events
            .iter()
            .filter(|event| event.receipt_ns <= cutoff)
            .copied()
            .collect();
        assert_eq!(received_prefix, prefix_events);
        assert_eq!(
            events
                .iter()
                .map(|event| event.source_ns)
                .collect::<Vec<_>>(),
            vec![
                base,
                base + 100_000_000,
                base + 1_100_000_000,
                base + 1_900_000_000
            ]
        );
        assert_eq!(
            events
                .iter()
                .map(|event| event.receipt_ns)
                .collect::<Vec<_>>(),
            vec![
                base,
                base + 1_000_000_000,
                base + 2_000_000_000,
                base + 2_000_000_000
            ]
        );
        // Report order, not arrival order, carries quality: the two rows before the qualified
        // one stay below the bar (quality unknown), the qualified row passes.
        let flagged = events
            .iter()
            .map(|event| match event.kind {
                crate::input::EventKind::Position { accuracy, .. } => Some(accuracy.low_quality),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(flagged, vec![None, Some(true), Some(true), Some(false)]);
        assert!(matches!(
            events.first().map(|event| event.kind),
            Some(crate::input::EventKind::Ground)
        ));
        Ok(())
    }

    struct FixedSeedMultistreamCorpus {
        streams: [Vec<RecordedFrame>; 3],
        raw_receipts: [Vec<i64>; 3],
    }

    fn fixed_seed_multistream_corpus(
        base: i64,
    ) -> Result<FixedSeedMultistreamCorpus, Box<dyn Error>> {
        let mut ground = crate::recordings::test_support::valid_adsb_row(base, 0xABCDEF, 0, 0);
        ground.flags |= oa_adsb::F_GROUND;
        ground.baro_alt_ft = oa_adsb::NONE_I32;
        ground.gs_dkt = 100;
        let mut no_quality = crate::recordings::test_support::valid_adsb_row(
            base + 1_100_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        no_quality.nic = oa_adsb::NONE_U8;
        no_quality.nac_p = oa_adsb::NONE_U8;
        no_quality.nac_v = oa_adsb::NONE_U8;
        no_quality.sil = oa_adsb::NONE_U8;
        no_quality.version = oa_adsb::NONE_U8;
        let mut late_quality = crate::recordings::test_support::valid_adsb_row(
            base + 900_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        late_quality.callsign = *b"LATEQUAL";
        let first_stream = vec![
            crate::recordings::test_support::adsb_frame(2, 0, 1, base, Some(1), 100, &[ground])
                .map_err(std::io::Error::other)?,
            crate::recordings::test_support::adsb_frame(
                2,
                0,
                2,
                base + 1_100_000_000,
                Some(2),
                200,
                &[no_quality],
            )
            .map_err(std::io::Error::other)?,
            crate::recordings::test_support::adsb_frame(
                2,
                0,
                3,
                base + 2_100_000_000,
                Some(3),
                300,
                &[late_quality],
            )
            .map_err(std::io::Error::other)?,
        ];

        let mut equal_ground =
            crate::recordings::test_support::valid_adsb_row(base + 700_000_000, 0x123456, 0, 0);
        equal_ground.flags |= oa_adsb::F_GROUND;
        equal_ground.baro_alt_ft = oa_adsb::NONE_I32;
        equal_ground.gs_dkt = 100;
        equal_ground.callsign = *b"GROUNDED";
        let mut equal_position = crate::recordings::test_support::valid_adsb_row(
            base + 700_000_000,
            0x123456,
            420_000_000,
            -873_000_000,
        );
        equal_position.callsign = *b"POSITION";
        let mut equal_filler = crate::recordings::test_support::valid_adsb_row(
            base + 700_000_000,
            0x654321,
            421_000_000,
            -873_000_000,
        );
        equal_filler.callsign = *b"FILLER01";
        let stale = oa_adsb::Row {
            flags: oa_adsb::F_STALE,
            time_ns: base + 600_000_000,
            callsign: *b"STALE123",
            ..equal_position
        };
        let second_stream = vec![
            crate::recordings::test_support::adsb_frame(
                1,
                1,
                1,
                base + 600_000_000,
                None,
                400,
                &[equal_filler, equal_ground],
            )
            .map_err(std::io::Error::other)?,
            crate::recordings::test_support::adsb_frame(
                2,
                1,
                2,
                base + 700_000_000,
                Some(4),
                500,
                &[stale],
            )
            .map_err(std::io::Error::other)?,
        ];
        let third_stream = vec![crate::recordings::test_support::adsb_frame(
            2,
            2,
            1,
            base + 700_000_000,
            Some(5),
            600,
            &[equal_position],
        )
        .map_err(std::io::Error::other)?];
        let streams = [first_stream, second_stream, third_stream];
        // OAF1 receipt is max(header, row source); OAF2 receipt is its frame header.
        let raw_receipts = [
            vec![base, base + 1_100_000_000, base + 2_100_000_000],
            vec![base + 700_000_000, base + 700_000_000],
            vec![base + 700_000_000],
        ];

        Ok(FixedSeedMultistreamCorpus {
            streams,
            raw_receipts,
        })
    }

    fn assert_prefix_stable_for_order(
        base: i64,
        seed: usize,
        order: [usize; 3],
    ) -> Result<(), Box<dyn Error>> {
        let corpus = fixed_seed_multistream_corpus(base)?;
        let mut streams = Vec::new();
        let mut raw_receipts = Vec::new();
        for (stream_id, corpus_id) in order.into_iter().enumerate() {
            let mut frames = corpus
                .streams
                .get(corpus_id)
                .ok_or_else(|| std::io::Error::other("fixed stream seed is invalid"))?
                .clone();
            for frame in &mut frames {
                frame.stream_index = u8::try_from(stream_id)?;
            }
            streams.push(frames);
            raw_receipts.push(
                corpus
                    .raw_receipts
                    .get(corpus_id)
                    .ok_or_else(|| std::io::Error::other("fixed receipt seed is invalid"))?
                    .clone(),
            );
        }
        let full_paths = [
            temporary_path(&format!("prefix_{seed}_full_0"))?,
            temporary_path(&format!("prefix_{seed}_full_1"))?,
            temporary_path(&format!("prefix_{seed}_full_2"))?,
        ];
        for (path, frames) in full_paths.iter().zip(&streams) {
            write_adsb_fixture_stream(path, frames)?;
        }
        let full = normalized_fixtures(&full_paths)?;
        let cli_inputs = full_paths
            .iter()
            .map(|path| crate::recordings_reader::RecordingInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            })
            .collect::<Vec<_>>();
        let cli = crate::recordings_cli::convert_recordings(&cli_inputs, *b"ZAU1")
            .map_err(|error| std::io::Error::other(format!("public conversion: {error:?}")))?;
        assert_eq!(cli.adaptation.events, full);
        let mut materialized_frames = streams.iter().flatten().cloned().collect::<Vec<_>>();
        crate::recordings_reader::sort_recording_frames(&mut materialized_frames);
        let decoded_bytes = materialized_frames.iter().try_fold(0u64, |total, frame| {
            let frame_bytes = u64::try_from(frame.payload.len()).map_err(std::io::Error::other)?;
            total
                .checked_add(frame_bytes)
                .ok_or_else(|| std::io::Error::other("fixture byte total overflow"))
        })?;
        let materialized = crate::recordings::adapt_recorded_frames(
            &materialized_frames,
            crate::recordings_reader::RecordingCounts {
                total_frames: u64::try_from(materialized_frames.len())?,
                total_bytes: decoded_bytes,
                total_decoded_bytes: decoded_bytes,
                ..crate::recordings_reader::RecordingCounts::default()
            },
            crate::recordings::DEVELOPMENT_RECORDING_BUDGET.max_rows,
            *b"ZAU1",
        )
        .map_err(|error| {
            std::io::Error::other(format!("materialized ADS-B adaptation: {error:?}"))
        })?;
        assert_eq!(
            materialized.events, full,
            "materialized path diverged for seed {seed}"
        );
        let mut cutoffs = raw_receipts.iter().flatten().copied().collect::<Vec<_>>();
        cutoffs.push(base + 600_000_000); // OAF1 header precedes the first row's raw receipt.
        cutoffs.sort_unstable();
        cutoffs.dedup();

        for (cutoff_index, cutoff) in cutoffs.into_iter().enumerate() {
            let prefix_paths = [
                temporary_path(&format!("prefix_{seed}_{cutoff_index}_0"))?,
                temporary_path(&format!("prefix_{seed}_{cutoff_index}_1"))?,
                temporary_path(&format!("prefix_{seed}_{cutoff_index}_2"))?,
            ];
            for ((path, frames), receipts) in prefix_paths.iter().zip(&streams).zip(&raw_receipts) {
                let received = frames
                    .iter()
                    .zip(receipts)
                    .filter(|(_, raw_receipt_ns)| **raw_receipt_ns <= cutoff)
                    .map(|(frame, _)| frame.clone())
                    .collect::<Vec<_>>();
                write_adsb_fixture_stream(path, &received)?;
            }
            let prefix = normalized_fixtures(&prefix_paths)?;
            let full_prefix = full
                .iter()
                .filter(|event| event.input_receipt_ns <= cutoff)
                .copied()
                .collect::<Vec<_>>();
            assert_eq!(
                full_prefix, prefix,
                "fixed-seed raw-receipt prefix diverged at seed {seed}, cutoff {cutoff}"
            );
            for path in prefix_paths {
                let _ = fs::remove_file(path);
            }
        }
        for path in full_paths {
            let _ = fs::remove_file(path);
        }
        // The row with no quality is admitted below the bar.
        assert!(full.iter().any(|event| matches!(
            event.kind,
            crate::input::EventKind::Position { accuracy, .. } if accuracy.low_quality
        )));
        assert!(full.iter().any(|event| matches!(
            event.kind,
            crate::input::EventKind::Position { track_callsign: Some(callsign), .. }
                if callsign == *b"POSITION"
        )));
        if seed == 0 {
            let target = full
                .iter()
                .filter(|event| event.identity.aircraft_address == 0x123456)
                .map(|event| event.kind)
                .collect::<Vec<_>>();
            // The ground row, the stale row (admitted now) and the equal-time position.
            assert_eq!(target.len(), 3);
            assert!(matches!(
                target.first(),
                Some(crate::input::EventKind::Ground)
            ));
            assert!(matches!(
                target.get(1),
                Some(crate::input::EventKind::Position { .. })
            ));
            assert!(matches!(
                target.get(2),
                Some(crate::input::EventKind::Position { .. })
            ));
        }
        Ok(())
    }

    // Kills state mutation by later-received source-older quality and any merge that is not
    // prefix-stable across the same public streaming adapter.
    // REQ: OA-RPL-037
    #[test]
    fn fixed_seed_multistream_replay_is_prefix_stable_by_raw_receipt() -> Result<(), Box<dyn Error>>
    {
        let base = 1_893_456_780_000_000_000i64;
        for (seed, order) in [[0, 1, 2], [1, 0, 2], [2, 1, 0]].into_iter().enumerate() {
            assert_prefix_stable_for_order(base, seed, order)?;
        }
        Ok(())
    }

    // Kills a later-received, source-older OAF2 quality row qualifying an earlier horizontal row.
    // REQ: OA-RPL-037
    #[test]
    fn later_oaf2_quality_cannot_qualify_an_earlier_received_position() -> Result<(), Box<dyn Error>>
    {
        let path = temporary_path("oaf2_quality_receipt_barrier")?;
        let prefix_path = temporary_path("oaf2_quality_receipt_prefix")?;
        let base = 1_893_456_780_000_000_000i64;
        let mut ground = crate::recordings::test_support::valid_adsb_row(base, 0xABCDEF, 0, 0);
        ground.flags |= oa_adsb::F_GROUND;
        ground.baro_alt_ft = oa_adsb::NONE_I32;
        ground.gs_dkt = 100;
        let mut horizontal = crate::recordings::test_support::valid_adsb_row(
            base + 1_100_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        horizontal.nic = oa_adsb::NONE_U8;
        horizontal.nac_p = oa_adsb::NONE_U8;
        horizontal.nac_v = oa_adsb::NONE_U8;
        horizontal.sil = oa_adsb::NONE_U8;
        horizontal.version = oa_adsb::NONE_U8;
        let late_quality = crate::recordings::test_support::valid_adsb_row(
            base + 900_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let frames = vec![
            crate::recordings::test_support::adsb_frame(2, 0, 1, base, Some(1), 0, &[ground])
                .map_err(std::io::Error::other)?,
            crate::recordings::test_support::adsb_frame(
                2,
                0,
                2,
                base + 1_100_000_000,
                Some(2),
                100,
                &[horizontal],
            )
            .map_err(std::io::Error::other)?,
            crate::recordings::test_support::adsb_frame(
                2,
                0,
                3,
                base + 2_100_000_000,
                Some(3),
                200,
                &[late_quality],
            )
            .map_err(std::io::Error::other)?,
        ];
        write_adsb_fixture_stream(&path, &frames)?;
        let retained_rows = frames
            .get(..2)
            .ok_or_else(|| std::io::Error::other("OAF2 prefix fixture has two frames"))?;
        write_adsb_fixture_stream(&prefix_path, retained_rows)?;
        let full = normalized_fixture(&path)?;
        let prefix = normalized_fixture(&prefix_path)?;
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(prefix_path);
        let cutoff = base + 2_000_000_000;
        let received_prefix: Vec<_> = full
            .iter()
            .filter(|event| event.receipt_ns <= cutoff)
            .copied()
            .collect();
        assert_eq!(received_prefix, prefix);
        assert_eq!(prefix.len(), 2);
        assert!(matches!(
            prefix.first().map(|event| event.kind),
            Some(crate::input::EventKind::Ground)
        ));
        assert!(matches!(
            prefix.get(1).map(|event| event.kind),
            Some(crate::input::EventKind::Position { .. })
        ));
        assert!(full.iter().any(|event| {
            event.receipt_ns > cutoff
                && matches!(event.kind, crate::input::EventKind::Position { .. })
        }));
        Ok(())
    }

    // Kills rebuilding a received prefix with changed source ordinals for a multirow OAF1 frame.
    // REQ: OA-RPL-037
    #[test]
    fn oaf1_received_row_prefix_preserves_original_frame_ordinal() -> Result<(), Box<dyn Error>> {
        let full_path = temporary_path("oaf1_row_prefix_full")?;
        let prefix_path = temporary_path("oaf1_row_prefix_cut")?;
        let base = 1_893_456_780_000_000_000i64;
        let first = crate::recordings::test_support::valid_adsb_row(
            base,
            0xABC001,
            419_000_000,
            -873_000_000,
        );
        let later = crate::recordings::test_support::valid_adsb_row(
            base + 1_100_000_000,
            0xABC002,
            420_000_000,
            -873_000_000,
        );
        let full_frame =
            crate::recordings::test_support::adsb_frame(1, 0, 1, base, None, 0, &[first, later])
                .map_err(std::io::Error::other)?;
        let prefix_frame =
            crate::recordings::test_support::adsb_frame(1, 0, 1, base, None, 0, &[first])
                .map_err(std::io::Error::other)?;
        write_adsb_fixture_stream(&full_path, &[full_frame])?;
        write_adsb_fixture_stream(&prefix_path, &[prefix_frame])?;
        let mut full = Vec::new();
        let mut prefix = Vec::new();
        for (path, output) in [(&full_path, &mut full), (&prefix_path, &mut prefix)] {
            let inputs = [StreamInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            }];
            super::stream_normalized_events(&inputs, None, *b"ZAU1", |event, origin, _| {
                output.push((event, origin.emitted_item_ordinal));
                Ok(())
            })?;
        }
        let _ = fs::remove_file(full_path);
        let _ = fs::remove_file(prefix_path);
        assert_eq!(full.len(), 2);
        assert_eq!(prefix.len(), 1);
        assert_eq!(full.first(), prefix.first());
        assert_eq!(full.get(1).map(|(_, ordinal)| *ordinal), Some(1));
        assert_eq!(prefix.first().map(|(_, ordinal)| *ordinal), Some(0));
        Ok(())
    }

    // Kills source-time windowing of OAF2 rows; the receipt is inside this requested window.
    // REQ: OA-RPL-037
    #[test]
    fn oaf2_window_uses_receipt_when_source_precedes_start() -> Result<(), Box<dyn Error>> {
        let path = temporary_path("oaf2_window_receipt")?;
        let sfdps_path = temporary_path("oaf2_window_receipt_sfdps")?;
        let start = 1_893_456_780_000_000_000i64;
        let end = start + 4_000_000_000;
        let row = crate::recordings::test_support::valid_adsb_row(
            start - 100_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let frame = crate::recordings::test_support::adsb_frame(
            2,
            0,
            1,
            start + 100_000_000,
            Some(1),
            0,
            &[row],
        )
        .map_err(std::io::Error::other)?;
        write_adsb_fixture_stream(&path, &[frame])?;
        write_kind_frames(&sfdps_path, &[(oa_feed::Kind::Status, start)])?;
        let inputs = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps_path.clone(),
            },
        ];
        let mut events = Vec::new();
        let summary = super::stream_normalized_events(
            &inputs,
            Some((start, end)),
            *b"ZAU1",
            |event, _, _| {
                events.push(event);
                Ok(())
            },
        )?;
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(sfdps_path);
        assert_eq!(summary.normalized_events, 1);
        assert_eq!(events.len(), 1);
        let event = events
            .first()
            .ok_or_else(|| std::io::Error::other("received-window event is missing"))?;
        assert_eq!(event.source_ns, start - 100_000_000);
        assert_eq!(event.input_receipt_ns, start + 100_000_000);
        assert!(matches!(
            event.kind,
            crate::input::EventKind::Position { .. }
        ));
        Ok(())
    }

    // Kills charging receipt-group measurement capacity for horizontal clearing candidates.
    // REQ: OA-RPL-037
    #[test]
    fn no_op_horizontal_rows_do_not_consume_the_256_event_cutoff() -> Result<(), Box<dyn Error>> {
        let path = temporary_path("crowded_noop_receipt")?;
        let source_ns = 1_893_456_780_000_000_000i64;
        let mut rows = (1..=255)
            .map(|icao| oa_adsb::Row {
                // A ground flag at 300 kt contradicts itself: a GroundUnknown no-op row.
                flags: oa_adsb::F_GROUND,
                baro_alt_ft: oa_adsb::NONE_I32,
                gs_dkt: 3_000,
                ..crate::recordings::test_support::valid_adsb_row(
                    source_ns,
                    0x100000 + icao,
                    419_000_000,
                    -873_000_000,
                )
            })
            .collect::<Vec<_>>();
        rows.push(crate::recordings::test_support::valid_adsb_row(
            source_ns,
            0xABC001,
            420_000_000,
            -873_000_000,
        ));
        rows.push(crate::recordings::test_support::valid_adsb_row(
            source_ns,
            0xABC002,
            421_000_000,
            -873_000_000,
        ));
        let frame =
            crate::recordings::test_support::adsb_frame(2, 0, 1, source_ns, Some(1), 0, &rows)
                .map_err(std::io::Error::other)?;
        write_adsb_fixture_stream(&path, &[frame])?;
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut events = Vec::new();
        let summary = super::stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
            events.push(event);
            Ok(())
        })?;
        let _ = fs::remove_file(path);
        assert_eq!(summary.source_counts[0].adsb_rows_in, 257);
        assert_eq!(summary.normalized_events, 257);
        assert_eq!(summary.quarantine_rows, 0);
        assert_eq!(events.len(), 257);
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == crate::input::EventKind::GroundUnknown)
                .count(),
            255
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, crate::input::EventKind::Position { .. }))
                .count(),
            2
        );
        assert!(events
            .iter()
            .filter(|event| matches!(event.kind, crate::input::EventKind::Position { .. }))
            .all(|event| event.identity.aircraft_address == 0xABC001
                || event.identity.aircraft_address == 0xABC002));
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, crate::input::EventKind::Position { .. }))
                .map(|event| event.identity.aircraft_address)
                .collect::<Vec<_>>(),
            vec![0xABC001, 0xABC002]
        );
        let mut cursor = crate::session::session_cursor_new();
        for event in events {
            crate::session::push_event(&mut cursor, event).map_err(|error| {
                std::io::Error::other(format!("phase row consumed POS budget: {error:?}"))
            })?;
        }
        let batch = crate::session::flush_receipt_group(&mut cursor)
            .map_err(|error| std::io::Error::other(format!("receipt group refused: {error:?}")))?
            .ok_or_else(|| std::io::Error::other("receipt group missing"))?;
        crate::session::summarize_input_batch(&batch).map_err(|error| {
            std::io::Error::other(format!("measurement admission refused: {error:?}"))
        })?;
        Ok(())
    }

    // Kills watermark arrival order overriding the single cross-format source/sequence/ordinal key.
    // REQ: OA-RPL-037
    #[test]
    fn oaf1_ground_then_equal_time_oaf2_position_uses_frame_sequence_order(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("oaf1_ground_oaf2_position_tie")?;
        let source_ns = 1_893_456_780_000_000_000i64;
        let mut ground = crate::recordings::test_support::valid_adsb_row(
            source_ns,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        ground.flags |= oa_adsb::F_GROUND;
        ground.baro_alt_ft = oa_adsb::NONE_I32;
        ground.gs_dkt = 100;
        let mut position = crate::recordings::test_support::valid_adsb_row(
            source_ns,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        position.callsign = *b"LATER001";
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        write_adsb_rows_with_header(&mut file, 1, 1, source_ns - 1_000_000_000, None, &[&ground])?;
        write_adsb_oaf2_rows(&mut file, 2, source_ns, 20, &[&position])?;
        file.sync_all()?;
        drop(file);

        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut observed = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, provenance, _| {
            observed.push((event, provenance));
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;

        assert_eq!(summary.normalized_events, 2);
        assert_eq!(observed.len(), 2);
        let (first_event, first_provenance) = observed
            .first()
            .ok_or_else(|| std::io::Error::other("first merged event is missing"))?;
        let (second_event, second_provenance) = observed
            .get(1)
            .ok_or_else(|| std::io::Error::other("later merged event is missing"))?;
        assert_eq!(first_event.kind, crate::input::EventKind::Ground);
        assert!(matches!(
            second_event.kind,
            crate::input::EventKind::Position {
                track_callsign: Some(callsign),
                ..
            } if callsign == *b"LATER001"
        ));
        assert_eq!(
            observed
                .iter()
                .map(|(event, _)| event.sequence)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert_eq!(first_provenance.frame_sequence, 1);
        assert_eq!(second_provenance.frame_sequence, 2);
        assert_eq!(first_event.source_ns, source_ns);
        assert_eq!(second_event.source_ns, source_ns);
        let normalized_events: Vec<_> = observed.iter().map(|(event, _)| *event).collect();
        assert_session_receipt_roundtrip(
            &normalized_events,
            &[(source_ns, source_ns, 0), (source_ns, source_ns, 1)],
        )?;
        Ok(())
    }

    // Kills admitting OAF2 GROUND rows sealed at either raw-source boundary or stopping later frames.
    // REQ: OA-RPL-037
    #[test]
    fn sealed_oaf2_ground_is_quarantined_and_later_position_continues() -> Result<(), Box<dyn Error>>
    {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("sealed_oaf2_ground_continues")?;
        let sealed = oa_sealed::Sealed::production()
            .windows()
            .first()
            .ok_or_else(|| std::io::Error::other("production sealed window exists"))?;
        let source_ns = sealed.from_ns + 1;
        let first_header_ns = sealed.to_ns + 1_000_000_000;
        let later_ns = first_header_ns;
        let mut ground = crate::recordings::test_support::valid_adsb_row(
            source_ns,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        ground.flags |= oa_adsb::F_GROUND;
        ground.baro_alt_ft = oa_adsb::NONE_I32;
        ground.gs_dkt = 100;
        let mut upper_sealed_ground = ground;
        upper_sealed_ground.time_ns = sealed.to_ns - 1;
        upper_sealed_ground.callsign = *b"UPPER001";
        let mut stale = crate::recordings::test_support::valid_adsb_row(
            later_ns,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        stale.flags |= oa_adsb::F_STALE;
        stale.callsign = *b"STALE001";
        let mut position = stale;
        position.flags &= !oa_adsb::F_STALE;
        position.callsign = *b"NEXT0001";
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        write_adsb_oaf2_rows(
            &mut file,
            1,
            first_header_ns,
            1,
            &[&ground, &upper_sealed_ground, &stale, &position],
        )?;
        file.sync_all()?;
        drop(file);

        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut events = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, provenance, _| {
            events.push((event, provenance));
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;

        // The stale row is admitted now; only the two sealed ground rows are quarantined.
        assert_eq!(summary.normalized_events, 2);
        assert_eq!(summary.quarantine_rows, 2);
        assert_eq!(events.len(), 2);
        let (event, provenance) = events
            .get(1)
            .ok_or_else(|| std::io::Error::other("healthy post-compaction position is missing"))?;
        let crate::input::EventKind::Position { track_callsign, .. } = event.kind else {
            return Err(std::io::Error::other("healthy row did not remain a position").into());
        };
        assert_eq!(track_callsign, Some(*b"NEXT0001"));
        assert_eq!(event.source_ns, later_ns);
        assert_eq!(provenance.emitted_item_ordinal, 3);
        assert_eq!(provenance.frame_sequence, 1);
        Ok(())
    }

    #[test]
    fn archive_out_of_domain_report_time_is_explicitly_refused() -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("adsb_max_source_time")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let row = crate::recordings::test_support::valid_adsb_row(
            i64::MAX,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        write_adsb_row(&mut file, 1, &row)?;
        file.sync_all()?;
        drop(file);
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut visited = false;
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |_, _, _| {
            visited = true;
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;
        assert!(summary.source_counts[0].adsb_rows_in > 0);
        assert_eq!(
            summary.source_counts[0].adsb_rows_dropped,
            summary.source_counts[0].adsb_rows_in
        );
        assert_eq!(
            summary.quarantine_rows,
            summary.source_counts[0].adsb_rows_dropped
        );
        assert!(!visited);
        Ok(())
    }

    #[test]
    fn global_mixed_source_watermark_keeps_same_cutoff_events_together(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use crate::session::{flush_receipt_group, push_event, session_cursor_new};
        use std::fs::OpenOptions;

        let adsb_path = temporary_path("mixed_source_adsb_watermark")?;
        let sfdps_first_path = temporary_path("mixed_source_sfdps_first")?;
        let sfdps_second_path = temporary_path("mixed_source_sfdps_second")?;
        let base = 1_893_553_445_000_000_000i64;
        let first = crate::recordings::test_support::valid_adsb_row(
            base + 100_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let same_cutoff = oa_adsb::Row {
            time_ns: base + 1_100_000_000,
            ..first
        };
        let later = oa_adsb::Row {
            time_ns: base + 2_100_000_000,
            ..first
        };
        let mut adsb = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&adsb_path)?;
        write_adsb_rows(&mut adsb, 1, &[&first, &same_cutoff])?;
        write_adsb_row(&mut adsb, 2, &later)?;
        adsb.sync_all()?;
        drop(adsb);

        let payload_at = |timestamp: &str| {
            format!(
                r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZAU" source="TH" system="SLC" timestamp="{timestamp}"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><flightIdentification aircraftIdentification="ABC123"/><aircraftDescription aircraftAddress="ABCDEF"/><controllingUnit unitIdentifier="ZAU" sectorIdentifier="03"/></flight></message></ns5:MessageCollection>"#
            )
            .into_bytes()
        };
        write_payload_frame(
            &sfdps_first_path,
            oa_feed::Kind::Message,
            1,
            base + 1_500_000_000,
            &payload_at("2030-01-02T03:04:06.500Z"),
        )?;
        write_payload_frame(
            &sfdps_second_path,
            oa_feed::Kind::Message,
            1,
            base + 2_010_000_000,
            &payload_at("2030-01-02T03:04:06.750Z"),
        )?;
        let inputs = [
            StreamInput {
                source: RecordingSource::Adsb,
                path: adsb_path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps_first_path.clone(),
            },
            StreamInput {
                source: RecordingSource::Sfdps,
                path: sfdps_second_path.clone(),
            },
        ];
        let mut cursor = session_cursor_new();
        let mut completed = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
            if let Some(batch) = push_event(&mut cursor, event)
                .map_err(|error| format!("session rejected mixed-source order: {error:?}"))?
            {
                completed.push(batch);
            }
            Ok(())
        });
        let _ = fs::remove_file(&adsb_path);
        let _ = fs::remove_file(&sfdps_first_path);
        let _ = fs::remove_file(&sfdps_second_path);
        result?;
        if let Some(batch) = flush_receipt_group(&mut cursor)
            .map_err(|error| std::io::Error::other(format!("session flush: {error:?}")))?
        {
            completed.push(batch);
        }
        assert!(completed.iter().any(|batch| {
            batch.receipt_ns == base + 2_000_000_000
                && batch
                    .events
                    .iter()
                    .any(|event| event.source == crate::input::SourceKind::Surveillance)
                && batch
                    .events
                    .iter()
                    .any(|event| event.source == crate::input::SourceKind::Flight)
        }));
        Ok(())
    }

    // Mutation killed: the streaming adapter discards a cutoff before the stateful runtime
    // can classify phase candidates and preserve safety events.
    // REQ: OA-RPL-037
    #[test]
    fn normalized_stream_transports_oversized_adsb_receipt_group_to_runtime(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("oversized_receipt")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let source_ns = 1_893_456_780_000_000_000i64;
        let receive_ns = source_ns;
        write_adsb_message_with_reports(&mut file, 1, source_ns, receive_ns, 300)?;
        file.sync_all()?;
        drop(file);
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut visited = 0u64;
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |_, _, _| {
            visited += 1;
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;
        let adsb = summary.source_counts[0];
        assert_eq!(adsb.message_frames, 1);
        assert!(adsb.candidate_events_before_receipt_filter > 256);
        assert_eq!(
            adsb.max_candidate_events_per_frame,
            adsb.candidate_events_before_receipt_filter
        );
        assert!(summary.quarantine_rows < adsb.candidate_events_before_receipt_filter);
        assert!(adsb.quarantine_rows < adsb.candidate_events_before_receipt_filter);
        assert_eq!(visited, summary.normalized_events);
        Ok(())
    }

    #[test]
    fn recorded_hour_normalizer_uses_explicit_8192_receipt_group_profile(
    ) -> Result<(), Box<dyn Error>> {
        use super::stream_normalized_events;
        use std::fs::OpenOptions;

        let path = temporary_path("recorded_hour_group")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let source_ns = 1_893_456_780_000_000_000i64;
        write_adsb_message_with_reports(&mut file, 1, source_ns, source_ns, 300)?;
        file.sync_all()?;
        drop(file);
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut visited = 0u64;
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |_, _, _| {
            visited += 1;
            Ok(())
        });
        let _ = fs::remove_file(&path);
        let summary = result?;
        assert_eq!(summary.normalized_events, 300);
        assert_eq!(visited, 300);
        Ok(())
    }

    // REQ: OA-MIG-415
    #[test]
    fn source_coverage_reports_unobserved_prefix_without_erasing_available_rows(
    ) -> Result<(), Box<dyn Error>> {
        use super::{source_coverage, StreamDigest};
        let start = 1_795_046_400_000_000_000i64;
        let end = 1_795_132_800_000_000_000i64;
        let streams = [
            StreamDigest {
                source: RecordingSource::Adsb,
                stream_index: 0,
                bytes: 10,
                expanded_bytes: 10,
                gzip: false,
                sha256: [1; 32],
                messages: 1,
                first_frame_receive_ns: Some(start + 17 * 60 * 1_000_000_000),
                last_frame_receive_ns: Some(end - 1),
                max_frame_gap_ns: 0,
            },
            StreamDigest {
                source: RecordingSource::Sfdps,
                stream_index: 1,
                bytes: 10,
                expanded_bytes: 10,
                gzip: false,
                sha256: [2; 32],
                messages: 1,
                first_frame_receive_ns: Some(start),
                last_frame_receive_ns: Some(end - 1),
                max_frame_gap_ns: 0,
            },
        ];
        let adsb = source_coverage(
            &streams,
            RecordingSource::Adsb,
            (start, end),
            60_000_000_000,
        )?;
        let sfdps = source_coverage(
            &streams,
            RecordingSource::Sfdps,
            (start, end),
            60_000_000_000,
        )?;
        assert!(!adsb.full_window_covered);
        assert_eq!(
            adsb.first_frame_receive_ns,
            Some(start + 17 * 60 * 1_000_000_000)
        );
        assert!(sfdps.full_window_covered);
        Ok(())
    }

    use super::{accumulate_adapter_diagnostics, NormalizedInputCounts};
    use crate::recordings::RecordedAdapterCounts;

    /// Every field of the per-frame counts is named here and in the two readers below, with no
    /// `..`, so a field added to `RecordedAdapterCounts` (or to the aggregate) stops the tests
    /// from building until it is decided. Each count gets a distinct nonzero value.
    fn sample_adapter_counts() -> RecordedAdapterCounts {
        RecordedAdapterCounts {
            frames_adsb: 7,
            adsb_squawk_invalid: 7_007,
            frames_sfdps: 14,
            nonmessage_frames_refused: 21,
            invalid_frame_metadata: 28,
            cutoff_negative_refused: 35,
            cutoff_zero_refused: 42,
            cutoff_sealed_receipt_refused: 49,
            cutoff_overflow_refused: 56,
            cutoff_sealed_issue_refused: 63,
            adsb_payload_refused: 70,
            adsb_rows_in: 77,
            adsb_rows_over_capacity: 84,
            adsb_rows_dropped: 91,
            adsb_ground_excluded: 98,
            adsb_unknown_ground_refused: 105,
            adsb_surface_obstacle_no_baro: 112,
            adsb_ground_contradicted: 119,
            adsb_source_ahead_refused: 126,
            adsb_native_flag_values: [0; 256],
            adsb_native_source_values: [0; 256],
            adsb_source_time_regressions: 133,
            adsb_rows_order_refused: 140,
            adsb_velocity_unavailable: 147,
            adsb_quality_removed: [0; 13],
            quality_cache_full: 154,
            adsb_unknown_gufi_positions: 161,
            sfdps_payload_refused: 168,
            sfdps_timestamp_precision_refused: 175,
            sfdps_rows_decoded: 182,
            sfdps_rows_not_decoded_capacity: 189,
            sfdps_frames_over_capacity: 196,
            sfdps_rows_refused: 203,
            sfdps_rows_no_operations: 210,
            sfdps_route_text_unusable: 0,
            sfdps_no_status: 217,
            sfdps_operations_unusable: 224,
            sfdps_owner_unknown: 231,
            sfdps_rows_positive_address: 238,
            sfdps_rows_nonempty_callsign: 245,
            sfdps_emitted_operations: core::array::from_fn(|i| i as u64 + 3),
            sfdps_handoff_incomplete: 252,
            sfdps_handoff_unknown_unit: 259,
            sfdps_handoff_receiving_only: 266,
            sfdps_departure_not_active: 273,
            sfdps_not_decoded: 280,
            sfdps_sealed_messages: 287,
            sfdps_positions_unmapped: 294,
            sfdps_field_errors: 301,
            sfdps_rejected_messages: 308,
            sfdps_unknown_elements: 315,
            sfdps_unknown_attributes: 322,
            sfdps_unknown_overflow: 329,
            unsupported_operations: core::array::from_fn(|i| i as u64 + 3),
            invalid_operation_time: 336,
            source_after_receipt: 343,
            adsb_source_after_receipt: 7_343,
            sfdps_source_after_receipt: 8_343,
            invalid_operation_identity: 350,
            invalid_operation_centre: 357,
            invalid_operation_address: 364,
            unbound_flight_updates: 371,
            invalid_position_rows: 378,
            output_capacity_refusals: 385,
            candidate_events_before_receipt_filter: 406,
            adsb_feed_outages: 9_434,
            sfdps_feed_outages: 10_434,
            unprocessed_frames: 441,
            events_emitted: 448,
        }
    }

    /// The SFDPS counts of one frame, by the name they have in the aggregate. The fields left
    /// `_` are not SFDPS counts: the ADS-B ones (aggregated at source 0) and the frame, cutoff
    /// and receipt-group counts both sources share, which the stream state and the summary keep.
    fn adapter_sfdps_scalars(adapter: &RecordedAdapterCounts) -> Vec<(&'static str, u64)> {
        let RecordedAdapterCounts {
            frames_adsb: _,
            adsb_squawk_invalid: _,
            frames_sfdps: _,
            nonmessage_frames_refused: _,
            invalid_frame_metadata: _,
            cutoff_negative_refused: _,
            cutoff_zero_refused: _,
            cutoff_sealed_receipt_refused: _,
            cutoff_overflow_refused: _,
            cutoff_sealed_issue_refused: _,
            adsb_payload_refused: _,
            adsb_rows_in: _,
            adsb_rows_over_capacity: _,
            adsb_rows_dropped: _,
            adsb_ground_excluded: _,
            adsb_unknown_ground_refused: _,
            adsb_surface_obstacle_no_baro: _,
            adsb_ground_contradicted: _,
            adsb_source_ahead_refused: _,
            adsb_native_flag_values: _,
            adsb_native_source_values: _,
            adsb_source_time_regressions: _,
            adsb_rows_order_refused: _,
            adsb_velocity_unavailable: _,
            adsb_quality_removed: _,
            quality_cache_full: _,
            adsb_unknown_gufi_positions: _,
            sfdps_payload_refused,
            sfdps_timestamp_precision_refused,
            sfdps_rows_decoded,
            sfdps_rows_not_decoded_capacity,
            sfdps_frames_over_capacity,
            sfdps_rows_refused,
            sfdps_rows_no_operations,
            sfdps_route_text_unusable: _,
            sfdps_no_status,
            sfdps_operations_unusable,
            sfdps_owner_unknown,
            sfdps_rows_positive_address,
            sfdps_rows_nonempty_callsign,
            sfdps_emitted_operations: _,
            sfdps_handoff_incomplete,
            sfdps_handoff_unknown_unit,
            sfdps_handoff_receiving_only,
            sfdps_departure_not_active,
            sfdps_not_decoded,
            sfdps_sealed_messages,
            sfdps_positions_unmapped,
            sfdps_field_errors,
            sfdps_rejected_messages,
            sfdps_unknown_elements,
            sfdps_unknown_attributes,
            sfdps_unknown_overflow,
            unsupported_operations: _,
            invalid_operation_time,
            source_after_receipt,
            adsb_source_after_receipt: _,
            sfdps_source_after_receipt: _,
            invalid_operation_identity,
            invalid_operation_centre,
            invalid_operation_address,
            unbound_flight_updates,
            invalid_position_rows: _,
            output_capacity_refusals,
            candidate_events_before_receipt_filter: _,
            adsb_feed_outages: _,
            sfdps_feed_outages: _,
            unprocessed_frames: _,
            events_emitted: _,
        } = *adapter;
        vec![
            ("sfdps_payload_refused", sfdps_payload_refused),
            (
                "sfdps_timestamp_precision_refused",
                sfdps_timestamp_precision_refused,
            ),
            ("sfdps_rows_decoded", sfdps_rows_decoded),
            (
                "sfdps_rows_not_decoded_capacity",
                sfdps_rows_not_decoded_capacity,
            ),
            ("sfdps_frames_over_capacity", sfdps_frames_over_capacity),
            ("sfdps_rows_refused", sfdps_rows_refused),
            ("sfdps_rows_no_operations", sfdps_rows_no_operations),
            ("sfdps_no_status", sfdps_no_status),
            ("sfdps_operations_unusable", sfdps_operations_unusable),
            ("sfdps_owner_unknown", sfdps_owner_unknown),
            ("sfdps_rows_positive_address", sfdps_rows_positive_address),
            ("sfdps_rows_nonempty_callsign", sfdps_rows_nonempty_callsign),
            ("sfdps_handoff_incomplete", sfdps_handoff_incomplete),
            ("sfdps_handoff_unknown_unit", sfdps_handoff_unknown_unit),
            ("sfdps_handoff_receiving_only", sfdps_handoff_receiving_only),
            ("sfdps_departure_not_active", sfdps_departure_not_active),
            ("sfdps_not_decoded", sfdps_not_decoded),
            ("sfdps_sealed_messages", sfdps_sealed_messages),
            ("sfdps_positions_unmapped", sfdps_positions_unmapped),
            ("sfdps_field_errors", sfdps_field_errors),
            ("sfdps_rejected_messages", sfdps_rejected_messages),
            ("sfdps_unknown_elements", sfdps_unknown_elements),
            ("sfdps_unknown_attributes", sfdps_unknown_attributes),
            ("sfdps_unknown_overflow", sfdps_unknown_overflow),
            ("invalid_operation_time", invalid_operation_time),
            ("invalid_operation_identity", invalid_operation_identity),
            ("invalid_operation_centre", invalid_operation_centre),
            ("invalid_operation_address", invalid_operation_address),
            ("source_after_receipt", source_after_receipt),
            ("sfdps_unbound_flight_updates", unbound_flight_updates),
            ("sfdps_output_capacity_refusals", output_capacity_refusals),
        ]
    }

    /// The same counts as the aggregate holds them.
    fn aggregate_sfdps_scalars(aggregate: &NormalizedInputCounts) -> Vec<(&'static str, u64)> {
        let NormalizedInputCounts {
            message_frames: _,
            adsb_squawk_invalid: _,
            candidate_events_before_receipt_filter: _,
            max_candidate_events_per_frame: _,
            outside_window_events: _,
            adsb_warmup_events: _,
            quality_cache_full: _,
            nonmessage_frames_refused: _,
            invalid_frame_metadata: _,
            cutoff_negative_refused: _,
            cutoff_zero_refused: _,
            cutoff_sealed_receipt_refused: _,
            cutoff_overflow_refused: _,
            cutoff_sealed_issue_refused: _,
            feed_outages: _,
            adsb_payload_refused: _,
            adsb_rows_over_capacity: _,
            adsb_output_capacity_refusals: _,
            quarantine_rows: _,
            quarantine_reason_counts: _,
            adsb_rows_in: _,
            adsb_rows_dropped: _,
            adsb_quality_removed: _,
            adsb_ground_excluded: _,
            adsb_unknown_ground_refused: _,
            adsb_surface_obstacle_no_baro: _,
            adsb_ground_contradicted: _,
            adsb_source_ahead_refused: _,
            adsb_source_time_regressions: _,
            adsb_rows_order_refused: _,
            adsb_velocity_unavailable: _,
            adsb_unknown_gufi_positions: _,
            invalid_position_rows: _,
            source_after_receipt,
            sfdps_rows_decoded,
            sfdps_rows_refused,
            sfdps_rows_no_operations,
            sfdps_route_text_unusable: _,
            sfdps_operations_unusable,
            sfdps_owner_unknown,
            sfdps_rows_positive_address,
            sfdps_rows_nonempty_callsign,
            sfdps_emitted_operations: _,
            sfdps_unsupported_operations: _,
            invalid_operation_time,
            invalid_operation_identity,
            invalid_operation_centre,
            invalid_operation_address,
            sfdps_field_errors,
            sfdps_rejected_messages,
            sfdps_payload_refused,
            sfdps_timestamp_precision_refused,
            sfdps_frames_over_capacity,
            sfdps_not_decoded,
            sfdps_rows_not_decoded_capacity,
            sfdps_sealed_messages,
            sfdps_no_status,
            sfdps_handoff_incomplete,
            sfdps_handoff_unknown_unit,
            sfdps_handoff_receiving_only,
            sfdps_departure_not_active,
            sfdps_positions_unmapped,
            sfdps_unknown_elements,
            sfdps_unknown_attributes,
            sfdps_unknown_overflow,
            sfdps_unbound_flight_updates,
            sfdps_output_capacity_refusals,
        } = *aggregate;
        vec![
            ("source_after_receipt", source_after_receipt),
            ("sfdps_rows_decoded", sfdps_rows_decoded),
            ("sfdps_rows_refused", sfdps_rows_refused),
            ("sfdps_rows_no_operations", sfdps_rows_no_operations),
            ("sfdps_operations_unusable", sfdps_operations_unusable),
            ("sfdps_owner_unknown", sfdps_owner_unknown),
            ("sfdps_rows_positive_address", sfdps_rows_positive_address),
            ("sfdps_rows_nonempty_callsign", sfdps_rows_nonempty_callsign),
            ("invalid_operation_time", invalid_operation_time),
            ("invalid_operation_identity", invalid_operation_identity),
            ("invalid_operation_centre", invalid_operation_centre),
            ("invalid_operation_address", invalid_operation_address),
            ("sfdps_field_errors", sfdps_field_errors),
            ("sfdps_rejected_messages", sfdps_rejected_messages),
            ("sfdps_payload_refused", sfdps_payload_refused),
            (
                "sfdps_timestamp_precision_refused",
                sfdps_timestamp_precision_refused,
            ),
            ("sfdps_frames_over_capacity", sfdps_frames_over_capacity),
            ("sfdps_not_decoded", sfdps_not_decoded),
            (
                "sfdps_rows_not_decoded_capacity",
                sfdps_rows_not_decoded_capacity,
            ),
            ("sfdps_sealed_messages", sfdps_sealed_messages),
            ("sfdps_no_status", sfdps_no_status),
            ("sfdps_handoff_incomplete", sfdps_handoff_incomplete),
            ("sfdps_handoff_unknown_unit", sfdps_handoff_unknown_unit),
            ("sfdps_handoff_receiving_only", sfdps_handoff_receiving_only),
            ("sfdps_departure_not_active", sfdps_departure_not_active),
            ("sfdps_positions_unmapped", sfdps_positions_unmapped),
            ("sfdps_unknown_elements", sfdps_unknown_elements),
            ("sfdps_unknown_attributes", sfdps_unknown_attributes),
            ("sfdps_unknown_overflow", sfdps_unknown_overflow),
            ("sfdps_unbound_flight_updates", sfdps_unbound_flight_updates),
            (
                "sfdps_output_capacity_refusals",
                sfdps_output_capacity_refusals,
            ),
        ]
    }

    // REQ: OA-REG-029
    #[test]
    fn every_sfdps_count_of_the_adapter_reaches_the_aggregate() -> Result<(), Box<dyn Error>> {
        let adapter = sample_adapter_counts();
        let mut aggregate = NormalizedInputCounts::default();
        // Two frames: the aggregate holds exactly twice each per-frame count.
        for _ in 0..2 {
            accumulate_adapter_diagnostics(&mut aggregate, &adapter, 1)?;
        }
        let per_frame = adapter_sfdps_scalars(&adapter);
        let total = aggregate_sfdps_scalars(&aggregate);
        assert_eq!(
            per_frame.len(),
            total.len(),
            "the aggregate has a field for every count"
        );
        for (name, one) in &per_frame {
            let both = total.iter().find(|(n, _)| n == name).map(|(_, v)| *v);
            assert!(*one > 0, "{name}: the sample gives every count a value");
            assert_eq!(
                both,
                Some(2 * one),
                "{name} is carried through the aggregate"
            );
        }
        // Operation counts by kind.
        for (name, one, both) in [
            (
                "sfdps_emitted_operations",
                adapter.sfdps_emitted_operations,
                aggregate.sfdps_emitted_operations,
            ),
            (
                "unsupported_operations",
                adapter.unsupported_operations,
                aggregate.sfdps_unsupported_operations,
            ),
        ] {
            for (kind, (a, b)) in one.iter().zip(both.iter()).enumerate() {
                assert_eq!(*b, 2 * a, "{name}[{kind}] is carried through the aggregate");
            }
        }
        Ok(())
    }

    // Derivation: the adapter counts from `sample_adapter_counts` (each a distinct value) are
    // accumulated twice at each source. The counts that were set but never aggregated are the
    // frame and cutoff refusals (every source) and the ADS-B payload, row-capacity and output
    // refusals (source 0): each must come out as exactly twice the per-frame value, and the
    // ADS-B-only ones must stay 0 at source 1.
    // REQ: OA-REG-033
    #[test]
    fn every_refusal_count_of_the_adapter_reaches_the_aggregate() -> Result<(), Box<dyn Error>> {
        let adapter = sample_adapter_counts();
        for source_index in [0usize, 1] {
            let mut aggregate = NormalizedInputCounts::default();
            for _ in 0..2 {
                accumulate_adapter_diagnostics(&mut aggregate, &adapter, source_index)?;
            }
            for (name, one, both) in [
                (
                    "nonmessage_frames_refused",
                    adapter.nonmessage_frames_refused,
                    aggregate.nonmessage_frames_refused,
                ),
                (
                    "invalid_frame_metadata",
                    adapter.invalid_frame_metadata,
                    aggregate.invalid_frame_metadata,
                ),
                (
                    "cutoff_negative_refused",
                    adapter.cutoff_negative_refused,
                    aggregate.cutoff_negative_refused,
                ),
                (
                    "cutoff_zero_refused",
                    adapter.cutoff_zero_refused,
                    aggregate.cutoff_zero_refused,
                ),
                (
                    "cutoff_sealed_receipt_refused",
                    adapter.cutoff_sealed_receipt_refused,
                    aggregate.cutoff_sealed_receipt_refused,
                ),
                (
                    "cutoff_overflow_refused",
                    adapter.cutoff_overflow_refused,
                    aggregate.cutoff_overflow_refused,
                ),
                (
                    "cutoff_sealed_issue_refused",
                    adapter.cutoff_sealed_issue_refused,
                    aggregate.cutoff_sealed_issue_refused,
                ),
            ] {
                assert!(one > 0, "{name}: the sample gives it a value");
                assert_eq!(both, 2 * one, "{name} at source {source_index}");
            }
            let adsb_only = [
                aggregate.adsb_payload_refused,
                aggregate.adsb_rows_over_capacity,
                aggregate.adsb_output_capacity_refusals,
            ];
            if source_index == 0 {
                assert_eq!(
                    adsb_only,
                    [
                        2 * adapter.adsb_payload_refused,
                        2 * adapter.adsb_rows_over_capacity,
                        2 * adapter.output_capacity_refusals
                    ]
                );
                assert_eq!(aggregate.sfdps_output_capacity_refusals, 0);
            } else {
                assert_eq!(adsb_only, [0, 0, 0]);
                assert_eq!(
                    aggregate.sfdps_output_capacity_refusals,
                    2 * adapter.output_capacity_refusals
                );
            }
        }
        Ok(())
    }

    // Derivation: the share is `after_receipt / rows`. ADS-B with 10 rows, 3 stamped late of which
    // 2 refused: 30.0%, 2 of 10 refused is not more than half, OK. With 6 refused of 10: INCOMPLETE.
    // SFDPS refuses every late row, so 5 late of 10 is exactly half (OK) and 6 of 10 is INCOMPLETE.
    // A source with no rows shows `-` and is never INCOMPLETE.
    // REQ: OA-REG-034
    #[test]
    fn the_stream_summary_reports_the_per_feed_share_and_flags_a_feed_over_half() {
        let counts = |rows: u64, late: u64, refused: u64| NormalizedInputCounts {
            adsb_rows_in: rows,
            sfdps_rows_decoded: rows,
            source_after_receipt: late,
            adsb_source_ahead_refused: refused,
            ..NormalizedInputCounts::default()
        };
        let adsb = counts(10, 3, 2).feed_loss(true);
        assert_eq!(adsb.share_text(), "3/10\t30.0%");
        assert!(!adsb.incomplete());
        assert!(counts(10, 6, 6).feed_loss(true).incomplete());
        assert!(!counts(10, 5, 5).feed_loss(false).incomplete());
        assert!(counts(10, 6, 6).feed_loss(false).incomplete());
        let none = counts(0, 0, 0).feed_loss(false);
        assert_eq!(none.share_text(), "0/0\t-");
        assert!(!none.incomplete());
    }

    /// The `(receipt second, sequence, P/D/U)` of each streamed event, and the summary.
    type OutageRun = (Vec<(i64, u64, char)>, super::NormalizedStreamSummary);

    fn outage_stream_events(seconds: &[i64]) -> Result<OutageRun, Box<dyn Error>> {
        use super::stream_normalized_events;
        const EPOCH_NS: i64 = 1_893_456_000_000_000_000;
        let path = temporary_path("feed_outage")?;
        let frames = seconds
            .iter()
            .enumerate()
            .map(|(index, second)| {
                let receipt_ns = EPOCH_NS + second * 1_000_000_000;
                let row = crate::recordings::test_support::valid_adsb_row(
                    receipt_ns,
                    0xABCDEF,
                    419_000_000 + index as i32 * 1_000,
                    -873_000_000,
                );
                crate::recordings::test_support::adsb_frame(
                    1,
                    0,
                    index as u64 + 1,
                    receipt_ns,
                    None,
                    index as u64 * 1_000,
                    &[row],
                )
                .map_err(std::io::Error::other)
            })
            .collect::<Result<Vec<_>, _>>()?;
        write_adsb_fixture_stream(&path, &frames)?;
        let inputs = [StreamInput {
            source: RecordingSource::Adsb,
            path: path.clone(),
        }];
        let mut rows = Vec::new();
        let result = stream_normalized_events(&inputs, None, *b"ZAU1", |event, _, _| {
            let label = match event.kind {
                crate::input::EventKind::FeedState {
                    available: true, ..
                } => 'U',
                crate::input::EventKind::FeedState { .. } => 'D',
                _ => 'P',
            };
            rows.push((
                (event.receipt_ns - EPOCH_NS) / 1_000_000_000,
                event.sequence,
                label,
            ));
            Ok(())
        });
        let _ = fs::remove_file(&path);
        Ok((rows, result?))
    }

    // Derivation: positions at 1 s, 2 s, 70 s and 71 s. The surveillance feed has no group from
    // 2 s to 70 s (68 s, over the 60 s limit): DOWN at 2 s, UP at 70 s, both with the importer's
    // reason, and the output sequences run 0..5 in file order with the two rows in them. The
    // summary counts the outage once and the two rows among the normalized events. One step either
    // side of the limit: 1 s then 61 s (60 s) has none; 1 s then 62 s (61 s) has one.
    // REQ: OA-REG-035
    #[test]
    fn the_window_importer_writes_feed_down_and_up_at_the_exact_times() -> Result<(), Box<dyn Error>>
    {
        let (rows, summary) = outage_stream_events(&[1, 2, 70, 71])?;
        assert_eq!(
            rows,
            vec![
                (1, 0, 'P'),
                (2, 1, 'P'),
                (2, 2, 'D'),
                (70, 3, 'U'),
                (70, 4, 'P'),
                (71, 5, 'P'),
            ]
        );
        assert_eq!(summary.source_counts[0].feed_outages, 1);
        assert_eq!(summary.source_counts[1].feed_outages, 0);
        assert_eq!(summary.normalized_events, 6);
        let (at_limit, summary) = outage_stream_events(&[1, 61])?;
        assert_eq!(at_limit, vec![(1, 0, 'P'), (61, 1, 'P')]);
        assert_eq!(summary.source_counts[0].feed_outages, 0);
        let (over_limit, summary) = outage_stream_events(&[1, 62])?;
        assert_eq!(
            over_limit,
            vec![(1, 0, 'P'), (1, 1, 'D'), (62, 2, 'U'), (62, 3, 'P')]
        );
        assert_eq!(summary.source_counts[0].feed_outages, 1);
        Ok(())
    }

    // Derivation: the batch importer (`adapt_recorded_frames`) and the window importer
    // (`stream_normalized_events`) read the same four ADS-B frames, at 1 s, 2 s, 70 s and 71 s
    // (an outage of 68 s), and at 1 s and 62 s (an outage of 61 s). Both place DOWN at the last
    // data and UP at the first resumed group, so the `(second, sequence, kind)` of every row,
    // FEED rows included, is identical.
    // REQ: OA-REG-035
    #[test]
    fn the_batch_and_window_importers_write_identical_feed_rows() -> Result<(), Box<dyn Error>> {
        const EPOCH_NS: i64 = 1_893_456_000_000_000_000;
        for seconds in [&[1i64, 2, 70, 71][..], &[1, 62], &[1, 61]] {
            let frames = seconds
                .iter()
                .enumerate()
                .map(|(index, second)| {
                    let receipt_ns = EPOCH_NS + second * 1_000_000_000;
                    let row = crate::recordings::test_support::valid_adsb_row(
                        receipt_ns,
                        0xABCDEF,
                        419_000_000 + index as i32 * 1_000,
                        -873_000_000,
                    );
                    crate::recordings::test_support::adsb_frame(
                        1,
                        0,
                        index as u64 + 1,
                        receipt_ns,
                        None,
                        index as u64 * 1_000,
                        &[row],
                    )
                    .map_err(std::io::Error::other)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let counts = crate::recordings_reader::RecordingCounts {
                total_decoded_bytes: frames.iter().map(|f| f.payload.len() as u64).sum(),
                total_frames: seconds.len() as u64,
                ..crate::recordings_reader::RecordingCounts::default()
            };
            let batch = crate::recordings::adapt_recorded_frames(&frames, counts, 16, *b"ZAU1")
                .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
            let batch_rows: Vec<(i64, u64, char)> = batch
                .events
                .iter()
                .map(|event| {
                    let label = match event.kind {
                        crate::input::EventKind::FeedState {
                            available: true, ..
                        } => 'U',
                        crate::input::EventKind::FeedState { .. } => 'D',
                        _ => 'P',
                    };
                    (
                        (event.receipt_ns - EPOCH_NS) / 1_000_000_000,
                        event.sequence,
                        label,
                    )
                })
                .collect();
            let (window_rows, summary) = outage_stream_events(seconds)?;
            assert_eq!(batch_rows, window_rows, "{seconds:?}");
            assert_eq!(
                batch.counts.adsb_feed_outages, summary.source_counts[0].feed_outages,
                "{seconds:?}"
            );
        }
        Ok(())
    }
}
