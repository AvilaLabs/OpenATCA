//! Replay is causal. The importer's output for issue cutoff T depends only on rows received at or before T. One merge order, (receipt time, stream id, frame sequence, row ordinal), governs every state change. Source time decides POS-versus-GROUND precedence; a GROUND and a POS row at equal source time resolve to GROUND_UNKNOWN in the session, whatever their merge order.
//!
//! Deterministic conversion of decoded recording rows into the normalized regional timeline.
//! Shell adapter (RULESET B1, B3, B7); callers own file decoding and receipt metadata.

use crate::input::{EventKind, Identity, NormalizedEvent, PositionAccuracy, SourceKind};
use crate::recordings_reader::{RecordedFrame, RecordingCounts, RecordingSource};

use oa_adsb::{
    decode_payload_lenient_with_dropped, reports_len, reports_push, reports_row, Reports, F_GROUND,
    NONE_I32, NONE_U16,
};
use oa_fixm::{new_events, Decoder, Field, Limits as FixmLimits};
use oa_flight::{
    Alt, ALT_NIL, ALT_SIMPLE, DOUBT_ALL, OP_ADDRESS, OP_ASSIGN, OP_CANCEL, OP_COMPLETE, OP_COUNT,
    OP_DEPART, OP_DOUBT, OP_DROP, OP_HO_ACCEPT, OP_HO_FAIL, OP_HO_INITIATE, OP_HO_RETRACT,
    OP_HO_TAKE, OP_HO_UPDATE, OP_IDENTITY, OP_INTERIM, OP_OWNER, OP_REQUEST, OP_SET_PLAN,
};
use oa_flight_sfdps::{row_ops_with_doubt, AdapterStats as SfdpsAdapterStats, MAX_OPS_PER_MESSAGE};
use oa_quarantine::{
    queue_new, route_input, Disposition, InputIdentity, InputOutcome, InputSource, QuarantineEvent,
    QuarantineQueue, ReasonFlags, SourceStats, REASON_ALTITUDE_ROUTE_INVALID,
    REASON_IDENTITY_OR_LOCATION_CONFLICT, REASON_INPUT_INVALID, REASON_RESOURCE_LIMIT,
    REASON_SURVEILLANCE_INVALID,
};
use oa_xml::{Limits as XmlLimits, Parser};
use std::time::Instant;

/// Stable source-order key supplied by the recording reader. It is preserved verbatim.
// A7.2: cold shell decoded row, retained only within bounded offline adaptation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedPosition {
    pub receipt_ns: i64,
    pub source_ns: i64,
    pub sequence: u64,
    pub address: u32,
    /// `Unique` is positive source evidence. `Unknown` and `Ambiguous` never receive a guessed ID.
    pub identity: RecordedIdentity,
    pub centre: [u8; 4],
    pub latitude_e7: i32,
    pub longitude_e7: i32,
    pub altitude_ft: Option<i32>,
    pub east_mmps: i32,
    pub north_mmps: i32,
    pub vertical_rate_fpm: Option<i32>,
    /// The report's own accuracy; the tracker's measurement noise comes from it.
    pub accuracy: PositionAccuracy,
    /// Mode 3/A code of the report (the 12-bit value of its four octal digits), if it carries one.
    pub squawk: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordedIdentity {
    Unknown,
    Unique { gufi: u128 },
    Ambiguous,
}

// A7.2: cold shell result counters for the position adapter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdapterCounts {
    pub examined: u64,
    pub emitted: u64,
    pub unknown_identity: u64,
    pub ambiguous_identity: u64,
    pub invalid_record: u64,
    pub invalid_time: u64,
    pub sealed_time: u64,
    pub invalid_address: u64,
    pub invalid_coordinate: u64,
    pub invalid_altitude: u64,
    pub invalid_centre: u64,
    pub over_capacity: u64,
}

// A7.2: cold shell adapter result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterOutput {
    /// Emitted rows remain in the exact input order; the adapter never sorts by either clock.
    pub events: Vec<NormalizedEvent>,
    pub counts: AdapterCounts,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterError {
    ZeroCapacity,
    CountOverflow,
    UnsupportedEvent,
    InvalidCentre,
    InvalidField,
    RowTooLong,
    FramesNotMerged,
    WorkBudget,
    AllocationRefused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CutoffRefusal {
    Negative,
    Zero,
    SealedReceipt,
    Overflow,
    SealedCutoff,
}

const NS_PER_SECOND: i64 = 1_000_000_000;

/// The most a row's source time may follow its receipt, ns. A row stamped further ahead is refused
/// and counted; one inside it is admitted (its issue cutoff is its own source second). One rule
/// for every ADS-B ingest path: it replaces both an unbounded OAF1 future stamp and OAF2's zero
/// tolerance.
pub const MAX_SOURCE_AHEAD_NS: i64 = 2 * NS_PER_SECOND;

/// A ground-flagged row that reports a ground speed above this, in 0.1 kt (250 kt), contradicts
/// itself: no aircraft taxis or rolls that fast, so the row is GroundUnknown evidence.
pub const GROUND_SPEED_CONTRADICTION_DKT: u16 = 2_500;

/// Runtime issue time is the next whole-second cutoff at or after exact source receipt.
/// Rounding up is conservative: the normalized session never sees a frame before it arrived.
fn issue_cutoff(receipt_ns: i64) -> Result<i64, CutoffRefusal> {
    if receipt_ns < 0 {
        return Err(CutoffRefusal::Negative);
    }
    if receipt_ns == 0 {
        return Err(CutoffRefusal::Zero);
    }
    if oa_sealed::in_sealed_window(receipt_ns) {
        return Err(CutoffRefusal::SealedReceipt);
    }
    let seconds = receipt_ns / NS_PER_SECOND;
    let cutoff = if receipt_ns % NS_PER_SECOND == 0 {
        receipt_ns
    } else {
        seconds
            .checked_add(1)
            .and_then(|n| n.checked_mul(NS_PER_SECOND))
            .ok_or(CutoffRefusal::Overflow)?
    };
    if oa_sealed::in_sealed_window(cutoff) {
        return Err(CutoffRefusal::SealedCutoff);
    }
    Ok(cutoff)
}

fn record_cutoff_refusal(counts: &mut RecordedAdapterCounts, refusal: CutoffRefusal) {
    let counter = match refusal {
        CutoffRefusal::Negative => &mut counts.cutoff_negative_refused,
        CutoffRefusal::Zero => &mut counts.cutoff_zero_refused,
        CutoffRefusal::SealedReceipt => &mut counts.cutoff_sealed_receipt_refused,
        CutoffRefusal::Overflow => &mut counts.cutoff_overflow_refused,
        CutoffRefusal::SealedCutoff => &mut counts.cutoff_sealed_issue_refused,
    };
    *counter = counter.saturating_add(1);
}

/// Development sizing for the next adapter increment. The work cap is checked against decoded
/// rows before conversion; byte capacity is checked by the caller before retaining source rows.
// A7.2: cold shell limits for offline conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingBudget {
    pub max_rows: usize,
    pub max_input_bytes: usize,
    pub max_work_items: usize,
}

/// 100k rows, 16 MiB on disk, bounded to one row conversion each. This is an offline development
/// profile aligned to the session input envelope, not a realtime or facility capacity claim.
pub const DEVELOPMENT_RECORDING_BUDGET: RecordingBudget = RecordingBudget {
    max_rows: 100_000,
    max_input_bytes: 16 * 1024 * 1024,
    max_work_items: 100_000,
};

/// Source decoder work caps for the 16 MiB OAF envelope. The ADS-B wire's shortest legacy row is
/// 64 bytes; FIXM rows are capped at the same 100k event budget as normalized output.
pub const MAX_ADSB_ROWS_PER_ADAPTATION: usize = 262_144;
pub const MAX_SFDPS_ROWS_PER_ADAPTATION: usize = 100_000;
/// Maximum manual-handling records: all bounded source rows plus one frame-level record per OAF
/// frame. This reserves a finite worst-case artifact instead of silently dropping overflow.
pub const MAX_QUARANTINE_RECORDS: usize = crate::recordings_reader::MAX_RECORDING_FRAMES
    + MAX_ADSB_ROWS_PER_ADAPTATION
    + MAX_SFDPS_ROWS_PER_ADAPTATION;

/// Worst-case retained normalized event storage for this profile, excluding allocator overhead.
/// This arithmetic is deliberately based on the actual inline event size, including route payload
/// space, rather than assuming every future input is a small position row.
pub fn event_storage_budget(budget: RecordingBudget) -> Result<usize, AdapterError> {
    core::mem::size_of::<NormalizedEvent>()
        .checked_mul(budget.max_rows)
        .ok_or(AdapterError::CountOverflow)
}

// A7.2: cold shell counters; not used in core hot-path storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedAdapterCounts {
    pub frames_adsb: u64,
    pub frames_sfdps: u64,
    pub nonmessage_frames_refused: u64,
    pub invalid_frame_metadata: u64,
    pub cutoff_negative_refused: u64,
    pub cutoff_zero_refused: u64,
    pub cutoff_sealed_receipt_refused: u64,
    pub cutoff_overflow_refused: u64,
    pub cutoff_sealed_issue_refused: u64,
    pub adsb_payload_refused: u64,
    pub adsb_rows_in: u64,
    pub adsb_rows_over_capacity: u64,
    pub adsb_rows_dropped: u64,
    pub adsb_ground_excluded: u64,
    /// Unknown-ground rows rejected before publication because their address is not usable.
    pub adsb_unknown_ground_refused: u64,
    /// Non-ground rows without a usable barometric altitude whose emitter category is a surface
    /// vehicle or an obstacle. They stay GroundUnknown evidence and are never tracked.
    pub adsb_surface_obstacle_no_baro: u64,
    /// Ground rows that report a ground speed above [`GROUND_SPEED_CONTRADICTION_DKT`]: taken as
    /// GroundUnknown, never as ground.
    pub adsb_ground_contradicted: u64,
    /// Rows whose source time is more than [`MAX_SOURCE_AHEAD_NS`] after the frame's receipt:
    /// refused on every ADS-B ingest path.
    pub adsb_source_ahead_refused: u64,
    /// Decoded source flag byte frequencies, including excluded ground/unknown rows.
    pub adsb_native_flag_values: [u64; 256],
    /// Decoded source selector frequencies, including absent/unknown selectors.
    pub adsb_native_source_values: [u64; 256],
    pub adsb_source_time_regressions: u64,
    pub adsb_rows_order_refused: u64,
    pub adsb_velocity_unavailable: u64,
    /// Thirteen oa-truth quality refusal reasons, in the decoder's stable reason order.
    pub adsb_quality_removed: [u64; 13],
    /// ADS-B rows that carried quality fields a full quality cache could not keep for the aircraft.
    /// The row is not dropped for it: it is tracked on its own fields, flagged low quality when
    /// those do not meet the bar. A row with no quality fields has nothing to keep and is not counted.
    pub quality_cache_full: u64,
    pub adsb_unknown_gufi_positions: u64,
    /// ADS-B rows whose squawk is present but not four octal digits (a digit 8 or 9, or above
    /// 7777): published without a code, never with a guessed one.
    pub adsb_squawk_invalid: u64,
    pub sfdps_payload_refused: u64,
    pub sfdps_timestamp_precision_refused: u64,
    pub sfdps_rows_decoded: u64,
    pub sfdps_rows_not_decoded_capacity: u64,
    pub sfdps_frames_over_capacity: u64,
    pub sfdps_rows_refused: u64,
    pub sfdps_rows_no_operations: u64,
    pub sfdps_no_status: u64,
    pub sfdps_operations_unusable: u64,
    pub sfdps_owner_unknown: u64,
    pub sfdps_rows_positive_address: u64,
    pub sfdps_rows_nonempty_callsign: u64,
    /// Raw operation kinds emitted by row_ops before whole-row normalization admission.
    pub sfdps_emitted_operations: [u64; OP_COUNT],
    pub sfdps_handoff_incomplete: u64,
    pub sfdps_handoff_unknown_unit: u64,
    pub sfdps_handoff_receiving_only: u64,
    pub sfdps_departure_not_active: u64,
    pub sfdps_not_decoded: u64,
    pub sfdps_sealed_messages: u64,
    pub sfdps_positions_unmapped: u64,
    pub sfdps_field_errors: u64,
    pub sfdps_rejected_messages: u64,
    pub sfdps_unknown_elements: u64,
    pub sfdps_unknown_attributes: u64,
    pub sfdps_unknown_overflow: u64,
    pub unsupported_operations: [u64; OP_COUNT],
    pub invalid_operation_time: u64,
    /// Rows with a source time after their frame's receipt, on both feeds: the ADS-B rows (kept
    /// within [`MAX_SOURCE_AHEAD_NS`]) and the SFDPS rows (refused whole). The two feeds' own
    /// counts are the next two fields.
    pub source_after_receipt: u64,
    pub adsb_source_after_receipt: u64,
    pub sfdps_source_after_receipt: u64,
    pub invalid_operation_identity: u64,
    pub invalid_operation_centre: u64,
    pub invalid_operation_address: u64,
    pub unbound_flight_updates: u64,
    pub invalid_position_rows: u64,
    pub output_capacity_refusals: u64,
    /// Candidate normalized events before the receipt-gap filter refuses any group.
    pub candidate_events_before_receipt_filter: u64,
    pub receipt_gap_groups_refused: u64,
    pub receipt_gap_events_refused: u64,
    /// Surveillance-feed outages (no group for longer than the frame-gap limit) the importer marked
    /// with a `FEED DOWN` and `FEED UP` pair, by [`crate::feed_gap`].
    pub adsb_feed_outages: u64,
    /// The same for the flight-data feed.
    pub sfdps_feed_outages: u64,
    pub unprocessed_frames: u64,
    pub events_emitted: u64,
}

fn zero_recorded_adapter_counts() -> RecordedAdapterCounts {
    RecordedAdapterCounts {
        frames_adsb: 0,
        frames_sfdps: 0,
        nonmessage_frames_refused: 0,
        invalid_frame_metadata: 0,
        cutoff_negative_refused: 0,
        cutoff_zero_refused: 0,
        cutoff_sealed_receipt_refused: 0,
        cutoff_overflow_refused: 0,
        cutoff_sealed_issue_refused: 0,
        adsb_payload_refused: 0,
        adsb_rows_in: 0,
        adsb_rows_over_capacity: 0,
        adsb_rows_dropped: 0,
        adsb_ground_excluded: 0,
        adsb_unknown_ground_refused: 0,
        adsb_surface_obstacle_no_baro: 0,
        adsb_ground_contradicted: 0,
        adsb_source_ahead_refused: 0,
        adsb_native_flag_values: [0; 256],
        adsb_native_source_values: [0; 256],
        adsb_source_time_regressions: 0,
        adsb_rows_order_refused: 0,
        adsb_velocity_unavailable: 0,
        adsb_quality_removed: [0; 13],
        quality_cache_full: 0,
        adsb_unknown_gufi_positions: 0,
        adsb_squawk_invalid: 0,
        sfdps_payload_refused: 0,
        sfdps_timestamp_precision_refused: 0,
        sfdps_rows_decoded: 0,
        sfdps_rows_not_decoded_capacity: 0,
        sfdps_frames_over_capacity: 0,
        sfdps_rows_refused: 0,
        sfdps_rows_no_operations: 0,
        sfdps_no_status: 0,
        sfdps_operations_unusable: 0,
        sfdps_owner_unknown: 0,
        sfdps_rows_positive_address: 0,
        sfdps_rows_nonempty_callsign: 0,
        sfdps_emitted_operations: [0; OP_COUNT],
        sfdps_handoff_incomplete: 0,
        sfdps_handoff_unknown_unit: 0,
        sfdps_handoff_receiving_only: 0,
        sfdps_departure_not_active: 0,
        sfdps_not_decoded: 0,
        sfdps_sealed_messages: 0,
        sfdps_positions_unmapped: 0,
        sfdps_field_errors: 0,
        sfdps_rejected_messages: 0,
        sfdps_unknown_elements: 0,
        sfdps_unknown_attributes: 0,
        sfdps_unknown_overflow: 0,
        unsupported_operations: [0; OP_COUNT],
        invalid_operation_time: 0,
        source_after_receipt: 0,
        adsb_source_after_receipt: 0,
        sfdps_source_after_receipt: 0,
        invalid_operation_identity: 0,
        invalid_operation_centre: 0,
        invalid_operation_address: 0,
        unbound_flight_updates: 0,
        invalid_position_rows: 0,
        output_capacity_refusals: 0,
        candidate_events_before_receipt_filter: 0,
        receipt_gap_groups_refused: 0,
        receipt_gap_events_refused: 0,
        adsb_feed_outages: 0,
        sfdps_feed_outages: 0,
        unprocessed_frames: 0,
        events_emitted: 0,
    }
}

/// What one feed lost to a source time after its receipt. The adapters hold no tolerance for the
/// recorder clock beyond [`MAX_SOURCE_AHEAD_NS`] on ADS-B rows: a row stamped after its receipt is
/// counted here, and a feed that loses more than half its rows this way is reported INCOMPLETE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedLoss {
    pub feed: &'static str,
    /// Rows stamped after their receipt, kept or refused.
    pub after_receipt: u64,
    /// Rows refused for it.
    pub refused: u64,
    /// Rows the feed carried.
    pub total: u64,
}

impl FeedLoss {
    /// True when more than half the feed's rows were refused for a source time after receipt.
    pub fn incomplete(&self) -> bool {
        self.total > 0 && self.refused.saturating_mul(2) > self.total
    }

    /// `after/total` and its percentage to one decimal, or `-` when the feed carried no rows.
    pub fn share_text(&self) -> String {
        if self.total == 0 {
            return format!("{}/0\t-", self.after_receipt);
        }
        let tenths = u128::from(self.after_receipt).saturating_mul(1000) / u128::from(self.total);
        format!(
            "{}/{}\t{}.{}%",
            self.after_receipt,
            self.total,
            tenths / 10,
            tenths % 10
        )
    }

    /// The report lines of one feed: its share and whether the feed is INCOMPLETE.
    pub fn report_lines(&self, label: &str) -> String {
        format!(
            "{label}_source_after_receipt_share\t{}\n{label}_source_after_receipt_status\t{}\trefused={}\n",
            self.share_text(),
            if self.incomplete() { "INCOMPLETE" } else { "OK" },
            self.refused
        )
    }
}

impl RecordedAdapterCounts {
    /// Items the event cap refused: ADS-B and SFDPS rows over `max_events`, and the frames never
    /// processed because the output was already full. Any nonzero value makes the import INCOMPLETE.
    pub fn capacity_dropped(&self) -> u64 {
        self.output_capacity_refusals
            .saturating_add(self.unprocessed_frames)
    }

    /// The source-after-receipt loss of the ADS-B and SFDPS feeds, in that order.
    pub fn feed_losses(&self) -> [FeedLoss; 2] {
        [
            FeedLoss {
                feed: "adsb",
                after_receipt: self.adsb_source_after_receipt,
                refused: self.adsb_source_ahead_refused,
                total: self.adsb_rows_in,
            },
            FeedLoss {
                feed: "sfdps",
                after_receipt: self.sfdps_source_after_receipt,
                refused: self.sfdps_source_after_receipt,
                total: self.sfdps_rows_decoded,
            },
        ]
    }

    /// Why the import is INCOMPLETE, one reason per cause, or empty when nothing was lost to a cap
    /// or to the source-after-receipt rule.
    pub fn incomplete_reasons(&self) -> Vec<String> {
        let mut reasons = Vec::new();
        if self.capacity_dropped() > 0 {
            reasons.push(format!("capacity_dropped={}", self.capacity_dropped()));
        }
        for loss in self.feed_losses() {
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

// A7.2: cold shell output retained within offline input and work bounds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedAdaptation {
    pub events: Vec<NormalizedEvent>,
    /// One-to-one audit trail for every normalized event, preserving the actual OAF source stream,
    /// frame sequence, frame byte offset, and within-frame emitted-item ordinal.
    pub provenance: Vec<EventProvenance>,
    pub counts: RecordedAdapterCounts,
    pub recording: RecordingCounts,
    /// Refused source items with exact source-local locators for later manual retrieval.
    pub quarantine: Vec<RecordedQuarantine>,
    /// Final queue counters, partitioned by flight data, surveillance, and adaptation.
    pub quarantine_stats: [SourceStats; oa_quarantine::INPUT_SOURCE_COUNT],
}

/// One validated archive row with the original frame provenance needed for a later source-time
/// adaptation. Fields are private so the streaming caller cannot fabricate a row/frame pairing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DecodedAdsbRow {
    row: oa_adsb::Row,
    source_ordinal: usize,
    frame: DecodedAdsbFrameMetadata,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DecodedAdsbFrameMetadata {
    stream_index: u8,
    frame_sequence: u64,
    receipt_ns: i64,
    jms_timestamp_ms: i64,
    mono_ns: Option<u64>,
    oaf_flags: u8,
    byte_offset: u64,
    skipped_before: u64,
    payload_len: usize,
}

fn adsb_metadata_frame(metadata: &DecodedAdsbFrameMetadata) -> RecordedFrame {
    RecordedFrame {
        source: RecordingSource::Adsb,
        stream_index: metadata.stream_index,
        receipt_ns: metadata.receipt_ns,
        sequence: metadata.frame_sequence,
        jms_timestamp_ms: metadata.jms_timestamp_ms,
        mono_ns: metadata.mono_ns,
        oaf_flags: metadata.oaf_flags,
        byte_offset: metadata.byte_offset,
        skipped_before: metadata.skipped_before,
        kind: oa_feed::Kind::Message,
        payload: Vec::new(),
    }
}

impl DecodedAdsbRow {
    pub(crate) fn merge_key(&self) -> (i64, u8, u64, usize) {
        archive_merge_key(
            self.admission_receipt_ns(),
            self.frame.stream_index,
            self.frame.frame_sequence,
            self.source_ordinal,
        )
    }

    pub(crate) fn admission_receipt_ns(&self) -> i64 {
        self.frame.receipt_ns.max(self.row.time_ns)
    }

    pub(crate) fn is_oaf1(&self) -> bool {
        self.frame.mono_ns.is_none()
    }

    pub(crate) fn frame_sequence(&self) -> u64 {
        self.frame.frame_sequence
    }

    pub(crate) fn stream_index(&self) -> u8 {
        self.frame.stream_index
    }

    pub(crate) fn byte_offset(&self) -> u64 {
        self.frame.byte_offset
    }
}

fn archive_merge_key(
    receipt_ns: i64,
    stream_index: u8,
    frame_sequence: u64,
    ordinal: usize,
) -> (i64, u8, u64, usize) {
    (receipt_ns, stream_index, frame_sequence, ordinal)
}

/// Bounded decoded rows from one OAF message. Dropped source ordinals remain available for the
/// stream's existing row-level diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DecodedAdsbFrameRows {
    frame: DecodedAdsbFrameMetadata,
    declared_rows: usize,
    dropped_ordinals: Vec<usize>,
    source_time_regressions: bool,
    rows: Vec<DecodedAdsbRow>,
}

impl DecodedAdsbFrameRows {
    pub(crate) fn into_parts(self) -> (usize, Vec<usize>, bool, Vec<DecodedAdsbRow>) {
        (
            self.declared_rows,
            self.dropped_ordinals,
            self.source_time_regressions,
            self.rows,
        )
    }
}

/// All policy needed to convert a decoded row while committing its quality state in source-time
/// order. The row itself can only come from [`decode_ordered_adsb_frame`].
pub(crate) struct OrderedAdsbRowContext<'a> {
    pub(crate) row: DecodedAdsbRow,
    pub(crate) centre: [u8; 4],
    pub(crate) max_events: usize,
    pub(crate) sequence_starts: [u64; 2],
    pub(crate) quality_cache: &'a mut oa_track::adsb::AdsbQualityCache,
}

/// A manual-handling record linked to a bounded raw source item, never a copied payload.
// A7.2: cold offline output row capped by `MAX_QUARANTINE_RECORDS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordedQuarantine {
    pub event: QuarantineEvent,
    pub stream_index: u8,
    pub frame_sequence: u64,
    pub frame_byte_offset: u64,
    /// Rows use source ordinal + 1; 131071 is reserved for an unlocatable frame-level refusal.
    pub row_locator: u32,
    /// True means the source-class queue was full and immediate manual handling is required.
    pub manual_handling_required: bool,
}

const QUARANTINE_FRAME_ROW_LOCATOR: u32 = 131_071;
const QUARANTINE_ITEM_SHIFT: u32 = 17;

fn zero_quarantine_stats() -> [SourceStats; oa_quarantine::INPUT_SOURCE_COUNT] {
    [SourceStats {
        accepted: 0,
        queued: 0,
        queue_full_manual_events: 0,
        acknowledged: 0,
        reason_counts: [0; oa_quarantine::REASON_COUNTER_COUNT],
    }; oa_quarantine::INPUT_SOURCE_COUNT]
}

fn quarantine_source(source: RecordingSource) -> InputSource {
    match source {
        RecordingSource::Adsb => InputSource::Surveillance,
        RecordingSource::Sfdps => InputSource::FlightData,
    }
}

/// Account one source item after bounded decoding/validation. This classifies completed work; it
/// does not interrupt a parser or provide a wall-time preemption guarantee.
// The source locator, bounded queue, work accounting, and offline clock fields form one decision.
#[allow(clippy::too_many_arguments)]
fn quarantine_item(
    queue: &mut QuarantineQueue,
    records: &mut Vec<RecordedQuarantine>,
    frame: &RecordedFrame,
    row_locator: u32,
    reasons: u16,
    work_units: u32,
    work_limit: u32,
    clock_origin: Instant,
    item_started: Instant,
) -> Result<bool, AdapterError> {
    let source_instance = u16::from(frame.stream_index)
        .checked_add(1)
        .ok_or(AdapterError::CountOverflow)?;
    if frame.byte_offset >= (1u64 << (64 - QUARANTINE_ITEM_SHIFT))
        || row_locator >= (1u32 << QUARANTINE_ITEM_SHIFT)
    {
        return Err(AdapterError::WorkBudget);
    }
    let item_id = frame
        .byte_offset
        .checked_shl(QUARANTINE_ITEM_SHIFT)
        .and_then(|base| base.checked_add(u64::from(row_locator)))
        .ok_or(AdapterError::CountOverflow)?;
    let started_ns = i64::try_from(
        item_started
            .checked_duration_since(clock_origin)
            .ok_or(AdapterError::WorkBudget)?
            .as_nanos(),
    )
    .map_err(|_| AdapterError::CountOverflow)?;
    let completed_ns = i64::try_from(clock_origin.elapsed().as_nanos())
        .map_err(|_| AdapterError::CountOverflow)?;
    let decision = route_input(
        queue,
        InputOutcome {
            identity: InputIdentity {
                source: quarantine_source(frame.source),
                source_instance,
                item_id,
            },
            refusal_reasons: ReasonFlags(reasons),
            clock_domain_id: 1,
            started_at_ns: started_ns,
            completed_at_ns: completed_ns,
            // Offline importer classification observes completion only; it never claims to
            // preempt parser work. The finite byte/row ceilings bound actual work before loops.
            elapsed_limit_ns: u64::MAX,
            work_units,
            work_limit,
        },
    )
    .map_err(|_| AdapterError::WorkBudget)?;
    match decision {
        Disposition::Accepted => Ok(true),
        Disposition::Queued(event) | Disposition::ManualHandlingRequired(event) => {
            if records.len() >= MAX_QUARANTINE_RECORDS {
                return Err(AdapterError::WorkBudget);
            }
            records
                .try_reserve(1)
                .map_err(|_| AdapterError::AllocationRefused)?;
            records.push(RecordedQuarantine {
                event,
                stream_index: frame.stream_index,
                frame_sequence: frame.sequence,
                frame_byte_offset: frame.byte_offset,
                row_locator,
                manual_handling_required: matches!(
                    decision,
                    Disposition::ManualHandlingRequired(_)
                ),
            });
            Ok(false)
        }
    }
}

fn provenance_row_locator(origin: EventProvenance) -> Result<u32, AdapterError> {
    let row = match origin.source {
        RecordingSource::Adsb => origin.emitted_item_ordinal,
        RecordingSource::Sfdps => origin.emitted_item_ordinal / (MAX_OPS_PER_MESSAGE as u32),
    };
    row.checked_add(1)
        .filter(|value| *value < QUARANTINE_FRAME_ROW_LOCATOR)
        .ok_or(AdapterError::WorkBudget)
}

fn quarantine_origin(
    queue: &mut QuarantineQueue,
    records: &mut Vec<RecordedQuarantine>,
    origin: EventProvenance,
    reasons: u16,
    work_units: u32,
    clock_origin: Instant,
) -> Result<bool, AdapterError> {
    let frame = RecordedFrame {
        source: origin.source,
        stream_index: origin.stream_index,
        receipt_ns: origin.input_receipt_ns,
        sequence: origin.frame_sequence,
        jms_timestamp_ms: origin.jms_timestamp_ms,
        mono_ns: origin.mono_ns,
        oaf_flags: origin.oaf_flags,
        byte_offset: origin.frame_byte_offset,
        skipped_before: origin.skipped_before,
        kind: oa_feed::Kind::Message,
        payload: Vec::new(),
    };
    quarantine_item(
        queue,
        records,
        &frame,
        provenance_row_locator(origin)?,
        reasons,
        work_units,
        if origin.source == RecordingSource::Sfdps {
            MAX_OPS_PER_MESSAGE as u32
        } else {
            1
        },
        clock_origin,
        clock_origin,
    )
}

fn account_provenance_range(
    queue: &mut QuarantineQueue,
    records: &mut Vec<RecordedQuarantine>,
    provenance: &[EventProvenance],
    range: core::ops::Range<usize>,
    reasons: u16,
    clock_origin: Instant,
) -> Result<(), AdapterError> {
    let mut index = range.start;
    while index < range.end {
        let origin = *provenance
            .get(index)
            .ok_or(AdapterError::UnsupportedEvent)?;
        let key = (
            origin.source,
            origin.stream_index,
            origin.frame_sequence,
            origin.frame_byte_offset,
            provenance_row_locator(origin)?,
        );
        let mut end = index.checked_add(1).ok_or(AdapterError::CountOverflow)?;
        while end < range.end {
            let next = *provenance.get(end).ok_or(AdapterError::UnsupportedEvent)?;
            let next_key = (
                next.source,
                next.stream_index,
                next.frame_sequence,
                next.frame_byte_offset,
                provenance_row_locator(next)?,
            );
            if next_key != key {
                break;
            }
            end = end.checked_add(1).ok_or(AdapterError::CountOverflow)?;
        }
        let accepted = quarantine_origin(
            queue,
            records,
            origin,
            reasons,
            u32::try_from(end - index).map_err(|_| AdapterError::WorkBudget)?,
            clock_origin,
        )?;
        if (reasons == 0) != accepted {
            return Err(AdapterError::WorkBudget);
        }
        index = end;
    }
    Ok(())
}

fn account_final_events(
    queue: &mut QuarantineQueue,
    records: &mut Vec<RecordedQuarantine>,
    provenance: &[EventProvenance],
    clock_origin: Instant,
) -> Result<(), AdapterError> {
    account_provenance_range(
        queue,
        records,
        provenance,
        0..provenance.len(),
        0,
        clock_origin,
    )
}

// A7.2: cold provenance row paired with one normalized event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventProvenance {
    pub source: RecordingSource,
    pub stream_index: u8,
    pub frame_sequence: u64,
    /// Exact OAF receipt before conservative issue-cutoff ceiling.
    pub input_receipt_ns: i64,
    pub jms_timestamp_ms: i64,
    pub mono_ns: Option<u64>,
    pub oaf_flags: u8,
    pub frame_byte_offset: u64,
    pub skipped_before: u64,
    pub emitted_item_ordinal: u32,
    /// Raw flags and selector from the decoded source row, retained without interpretation loss.
    pub native_flags: u32,
    pub native_source: [u8; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdsGroundClass {
    Ground,
    Airborne,
    /// Not on the ground and no usable barometric altitude: tracked horizontally, altitude unknown.
    AirborneNoBaro,
    /// No usable barometric altitude and the emitter is a surface vehicle or an obstacle.
    SurfaceOrObstacle,
}

/// True for emitter category bytes that name something not flying: set C (high nibble 0xC) codes
/// 1 and 2 (surface emergency vehicle, surface service vehicle) and 3 to 5 (point obstacle,
/// cluster obstacle, line obstacle). `row.category` is the two hex digits of the DO-260B category
/// as one byte (`"A3"` is 0xA3, 0 if absent); `C0` (no information), unknown, reserved and absent
/// categories are not listed, so such an aircraft is tracked rather than hidden.
fn surface_or_obstacle_category(category: u8) -> bool {
    matches!(category, 0xc1..=0xc5)
}

/// `F_GROUND` is explicit ground classification; the readsb stale flag does not change the class
/// (a stale row is tracked like any other). A numeric usable barometric altitude makes an
/// airborne row; without one the row is still tracked, altitude unknown, unless the emitter
/// category says it is a surface vehicle or an obstacle. Runtime does not take the altitude as
/// proof of an airborne state.
fn adsb_ground_class(flags: u8, baro_alt_ft: i32, category: u8) -> AdsGroundClass {
    if flags & F_GROUND != 0 {
        AdsGroundClass::Ground
    } else if baro_alt_ft != NONE_I32 && usable_adsb_altitude(baro_alt_ft) {
        AdsGroundClass::Airborne
    } else if surface_or_obstacle_category(category) {
        AdsGroundClass::SurfaceOrObstacle
    } else {
        AdsGroundClass::AirborneNoBaro
    }
}

fn usable_adsb_altitude(altitude_ft: i32) -> bool {
    crate::input::altitude_in_bounds(altitude_ft)
}

/// Parses OAF messages, ceilings exact receipts to runtime issue cutoffs, then emits the complete
/// normalized timeline in cutoff/category/source order. ADS-B quality removals, unsupported source
/// precision and every unrepresentable operation are counted; no event fields are guessed.
pub fn adapt_recorded_frames(
    frames: &[RecordedFrame],
    recording_counts: RecordingCounts,
    max_events: usize,
    adsb_centre: [u8; 4],
) -> Result<RecordedAdaptation, AdapterError> {
    let mut out = adapt_recorded_frames_with_sequence_starts(
        frames,
        recording_counts,
        max_events,
        adsb_centre,
        [0, 0],
    )?;
    mark_feed_outages(&mut out, adsb_centre)?;
    Ok(out)
}

/// Output events with the importer's own `FEED` rows renumbered into each source's sequence.
struct FeedMarked {
    events: Vec<NormalizedEvent>,
    provenance: Vec<EventProvenance>,
    shift: [u64; 2],
    last: [u64; 2],
}

impl FeedMarked {
    fn push(
        &mut self,
        mut event: NormalizedEvent,
        origin: EventProvenance,
        synthetic: bool,
    ) -> Result<(), AdapterError> {
        if let Some(slot) = crate::feed_gap::feed_slot(event.source) {
            let shift = self.shift.get_mut(slot).ok_or(AdapterError::WorkBudget)?;
            let last = self.last.get_mut(slot).ok_or(AdapterError::WorkBudget)?;
            if synthetic {
                // One past the source's previous row; every later source row moves up with it.
                event.sequence = last.checked_add(1).ok_or(AdapterError::CountOverflow)?;
                *shift = shift.checked_add(1).ok_or(AdapterError::CountOverflow)?;
            } else {
                event.sequence = event
                    .sequence
                    .checked_add(*shift)
                    .ok_or(AdapterError::CountOverflow)?;
                event.source_message_id = event
                    .source_message_id
                    .map(|id| id.checked_add(*shift).ok_or(AdapterError::CountOverflow))
                    .transpose()?;
            }
            *last = event.sequence;
        }
        self.events
            .try_reserve(1)
            .map_err(|_| AdapterError::AllocationRefused)?;
        self.provenance
            .try_reserve(1)
            .map_err(|_| AdapterError::AllocationRefused)?;
        self.events.push(event);
        self.provenance.push(origin);
        Ok(())
    }
}

/// Writes `FEED DOWN` and `FEED UP` rows for every feed outage in the accepted timeline (RULESET
/// S1, S2): a feed with no receipt group for longer than the frame-gap limit is down from its last
/// data until it returns. Source rows keep their order; each source's sequences are renumbered so
/// the new rows fit between them.
fn mark_feed_outages(out: &mut RecordedAdaptation, centre: [u8; 4]) -> Result<(), AdapterError> {
    use crate::feed_gap::{FeedGate, GateError};
    if out.events.len() != out.provenance.len() {
        return Err(AdapterError::UnsupportedEvent);
    }
    let events = core::mem::take(&mut out.events);
    let provenance = core::mem::take(&mut out.provenance);
    let mut marked = FeedMarked {
        events: Vec::new(),
        provenance: Vec::new(),
        shift: [0; 2],
        last: [0; 2],
    };
    marked
        .events
        .try_reserve_exact(events.len())
        .map_err(|_| AdapterError::AllocationRefused)?;
    marked
        .provenance
        .try_reserve_exact(events.len())
        .map_err(|_| AdapterError::AllocationRefused)?;
    let mut gate = FeedGate::new(centre);
    let mut group = Vec::new();
    {
        let mut emit = |event, origin, synthetic| marked.push(event, origin, synthetic);
        let map_error = |error: GateError<AdapterError>| match error {
            GateError::Emit(error) => error,
            GateError::Allocation => AdapterError::AllocationRefused,
            GateError::Capacity => AdapterError::WorkBudget,
            GateError::Invariant => AdapterError::UnsupportedEvent,
        };
        let mut rows = events.into_iter().zip(provenance).peekable();
        while let Some(first) = rows.next() {
            let receipt = first.0.receipt_ns;
            group
                .try_reserve(1)
                .map_err(|_| AdapterError::AllocationRefused)?;
            group.push(first);
            while let Some(next) = rows.next_if(|(event, _)| event.receipt_ns == receipt) {
                group
                    .try_reserve(1)
                    .map_err(|_| AdapterError::AllocationRefused)?;
                group.push(next);
            }
            gate.push_group(&mut group, &mut emit).map_err(map_error)?;
        }
        gate.finish(&mut emit).map_err(map_error)?;
    }
    out.events = marked.events;
    out.provenance = marked.provenance;
    let [adsb, sfdps] = gate.outages();
    out.counts.adsb_feed_outages = adsb;
    out.counts.sfdps_feed_outages = sfdps;
    out.counts.events_emitted =
        u64::try_from(out.events.len()).map_err(|_| AdapterError::CountOverflow)?;
    Ok(())
}

/// Internal whole-batch adapter with explicit output sequence starts.
pub(crate) fn adapt_recorded_frames_with_sequence_starts(
    frames: &[RecordedFrame],
    recording_counts: RecordingCounts,
    max_events: usize,
    adsb_centre: [u8; 4],
    sequence_starts: [u64; 2],
) -> Result<RecordedAdaptation, AdapterError> {
    let mut quality = oa_track::adsb::AdsbQualityCache::default();
    adapt_recorded_frames_with_sequence_starts_and_quality(
        frames,
        recording_counts,
        max_events,
        adsb_centre,
        sequence_starts,
        &mut quality,
    )
}

/// Whole-batch adapter that lets an internal caller retain quality state for a separate source.
/// ADS-B phase state is owned by the batch or by [`crate::recordings_stream::stream_normalized_events`].
pub(crate) fn adapt_recorded_frames_with_sequence_starts_and_quality(
    frames: &[RecordedFrame],
    recording_counts: RecordingCounts,
    max_events: usize,
    adsb_centre: [u8; 4],
    sequence_starts: [u64; 2],
    quality_cache: &mut oa_track::adsb::AdsbQualityCache,
) -> Result<RecordedAdaptation, AdapterError> {
    validate_recorded_adaptation_input(frames, recording_counts, max_events, &adsb_centre)?;
    let mut adapter = RecordedFrameAdapter::new(
        recording_counts,
        max_events,
        adsb_centre,
        sequence_starts,
        quality_cache,
    )?;
    adapt_merged_inputs(frames, &mut adapter)?;
    adapter.finish()
}

enum MergedAdapterInput<'a> {
    Frame(&'a RecordedFrame),
    AdsbRow(&'a RecordedFrame, DecodedAdsbRow),
    AdsbFrame(DecodedAdsbFrameRows),
    AdsbOverflow(&'a RecordedFrame, usize),
}

impl MergedAdapterInput<'_> {
    fn key(&self) -> (i64, u8, u64, usize) {
        match self {
            Self::Frame(frame) => {
                archive_merge_key(frame.receipt_ns, frame.stream_index, frame.sequence, 0)
            }
            Self::AdsbRow(_, row) => row.merge_key(),
            Self::AdsbFrame(decoded) => archive_merge_key(
                decoded.frame.receipt_ns,
                decoded.frame.stream_index,
                decoded.frame.frame_sequence,
                0,
            ),
            Self::AdsbOverflow(frame, _) => {
                archive_merge_key(frame.receipt_ns, frame.stream_index, frame.sequence, 0)
            }
        }
    }
}

fn adapt_merged_inputs(
    frames: &[RecordedFrame],
    adapter: &mut RecordedFrameAdapter<'_>,
) -> Result<(), AdapterError> {
    let mut inputs = Vec::new();
    let mut adsb_rows_seen = 0usize;
    for frame in frames {
        if frame.source != RecordingSource::Adsb || frame.kind != oa_feed::Kind::Message {
            inputs
                .try_reserve(1)
                .map_err(|_| AdapterError::AllocationRefused)?;
            inputs.push(MergedAdapterInput::Frame(frame));
            continue;
        }
        let Ok(declared) = oa_adsb::payload_record_count(&frame.payload) else {
            inputs
                .try_reserve(1)
                .map_err(|_| AdapterError::AllocationRefused)?;
            inputs.push(MergedAdapterInput::Frame(frame));
            continue;
        };
        let next_rows = adsb_rows_seen
            .checked_add(declared)
            .ok_or(AdapterError::WorkBudget)?;
        if next_rows > MAX_ADSB_ROWS_PER_ADAPTATION {
            inputs
                .try_reserve(1)
                .map_err(|_| AdapterError::AllocationRefused)?;
            inputs.push(MergedAdapterInput::AdsbOverflow(frame, declared));
            adsb_rows_seen = next_rows;
            continue;
        }
        adsb_rows_seen = next_rows;
        match decode_ordered_adsb_frame(frame) {
            Ok(decoded) => {
                let mut decoded = decoded;
                let rows = std::mem::take(&mut decoded.rows);
                inputs
                    .try_reserve(rows.len().saturating_add(1))
                    .map_err(|_| AdapterError::AllocationRefused)?;
                inputs.push(MergedAdapterInput::AdsbFrame(decoded));
                inputs.extend(
                    rows.into_iter()
                        .map(|row| MergedAdapterInput::AdsbRow(frame, row)),
                );
            }
            Err(AdapterError::InvalidField) => {
                inputs
                    .try_reserve(1)
                    .map_err(|_| AdapterError::AllocationRefused)?;
                inputs.push(MergedAdapterInput::Frame(frame));
            }
            Err(error) => return Err(error),
        }
    }
    inputs.sort_by_key(|input| input.key());
    for input in inputs {
        match input {
            MergedAdapterInput::Frame(frame) => adapter.process_frame(frame)?,
            MergedAdapterInput::AdsbRow(frame, row) => {
                adapter.process_ordered_adsb_row(frame, row)?
            }
            MergedAdapterInput::AdsbFrame(decoded) => {
                adapter.account_ordered_adsb_frame(&decoded)?
            }
            MergedAdapterInput::AdsbOverflow(frame, rows) => {
                adapter.account_ordered_adsb_overflow(frame, rows)?
            }
        }
    }
    Ok(())
}

fn validate_recorded_adaptation_input(
    frames: &[RecordedFrame],
    recording_counts: RecordingCounts,
    max_events: usize,
    adsb_centre: &[u8; 4],
) -> Result<(), AdapterError> {
    if max_events == 0 {
        return Err(AdapterError::ZeroCapacity);
    }
    if max_events > DEVELOPMENT_RECORDING_BUDGET.max_rows
        || frames.len() > crate::recordings_reader::MAX_RECORDING_FRAMES
    {
        return Err(AdapterError::WorkBudget);
    }
    if !crate::input::is_valid_centre_code(adsb_centre) {
        return Err(AdapterError::InvalidCentre);
    }
    let declared_decoded = usize::try_from(recording_counts.total_decoded_bytes)
        .map_err(|_| AdapterError::WorkBudget)?;
    if declared_decoded > DEVELOPMENT_RECORDING_BUDGET.max_input_bytes {
        return Err(AdapterError::WorkBudget);
    }
    let mut frame_payload_bytes = 0usize;
    for frame in frames {
        frame_payload_bytes = frame_payload_bytes
            .checked_add(frame.payload.len())
            .ok_or(AdapterError::WorkBudget)?;
    }
    if frame_payload_bytes > declared_decoded {
        return Err(AdapterError::WorkBudget);
    }
    for pair in frames.windows(2) {
        let [before, after] = pair else {
            return Err(AdapterError::FramesNotMerged);
        };
        let before_key = (
            before.receipt_ns,
            before.stream_index,
            before.sequence,
            crate::recordings_reader::recording_source_rank(before.source),
            before.byte_offset,
        );
        let after_key = (
            after.receipt_ns,
            after.stream_index,
            after.sequence,
            crate::recordings_reader::recording_source_rank(after.source),
            after.byte_offset,
        );
        if after_key < before_key {
            return Err(AdapterError::FramesNotMerged);
        }
    }
    Ok(())
}

struct RecordedFrameAdapter<'a> {
    out: RecordedAdaptation,
    max_events: usize,
    adsb_centre: [u8; 4],
    next_surveillance_sequence: u64,
    next_flight_sequence: u64,
    parser: Option<Parser>,
    sfdps_decoder: Option<Decoder>,
    quarantine_queue: QuarantineQueue,
    conversion_started: Instant,
    quality_cache: &'a mut oa_track::adsb::AdsbQualityCache,
}

impl<'a> RecordedFrameAdapter<'a> {
    fn new(
        recording_counts: RecordingCounts,
        max_events: usize,
        adsb_centre: [u8; 4],
        sequence_starts: [u64; 2],
        quality_cache: &'a mut oa_track::adsb::AdsbQualityCache,
    ) -> Result<Self, AdapterError> {
        let mut out = RecordedAdaptation {
            events: Vec::new(),
            provenance: Vec::new(),
            counts: zero_recorded_adapter_counts(),
            recording: recording_counts,
            quarantine: Vec::new(),
            quarantine_stats: zero_quarantine_stats(),
        };
        out.events
            .try_reserve_exact(max_events.min(4096))
            .map_err(|_| AdapterError::AllocationRefused)?;
        out.provenance
            .try_reserve_exact(max_events.min(4096))
            .map_err(|_| AdapterError::AllocationRefused)?;
        Ok(Self {
            out,
            max_events,
            adsb_centre,
            next_surveillance_sequence: sequence_starts[0],
            next_flight_sequence: sequence_starts[1],
            parser: None,
            sfdps_decoder: None,
            quarantine_queue: queue_new(),
            conversion_started: Instant::now(),
            quality_cache,
        })
    }

    fn process_frame(&mut self, frame: &RecordedFrame) -> Result<(), AdapterError> {
        let frame_started = Instant::now();
        let Some(issue_receipt_ns) = self.admit_frame(frame, frame_started)? else {
            return Ok(());
        };
        self.adapt_frame(frame, issue_receipt_ns, frame_started)
    }

    fn process_ordered_adsb_row(
        &mut self,
        frame: &RecordedFrame,
        row: DecodedAdsbRow,
    ) -> Result<(), AdapterError> {
        let frame_started = Instant::now();
        let issue_receipt_ns =
            issue_cutoff(frame.receipt_ns).map_err(|_| AdapterError::InvalidField)?;
        let mut reports = Reports::default();
        reports_push(&mut reports, &row.row);
        let source_ordinals = [row.source_ordinal];
        let mut quarantine = std::mem::take(&mut self.out.quarantine);
        let result = adapt_adsb_rows(
            reports,
            &source_ordinals,
            AdsbFrameContext {
                frame,
                issue_receipt_ns,
                adsb_centre: self.adsb_centre,
                max_events: self.max_events,
                next_sequence: &mut self.next_surveillance_sequence,
                quarantine_queue: &mut self.quarantine_queue,
                quarantine: &mut quarantine,
                conversion_started: self.conversion_started,
                frame_started,
                out: &mut self.out,
                quality_cache: self.quality_cache,
            },
        );
        self.out.quarantine = quarantine;
        result
    }

    fn account_ordered_adsb_frame(
        &mut self,
        decoded: &DecodedAdsbFrameRows,
    ) -> Result<(), AdapterError> {
        self.out.counts.frames_adsb = self.out.counts.frames_adsb.saturating_add(1);
        self.out.counts.adsb_rows_in = self
            .out
            .counts
            .adsb_rows_in
            .checked_add(
                u64::try_from(decoded.declared_rows).map_err(|_| AdapterError::CountOverflow)?,
            )
            .ok_or(AdapterError::CountOverflow)?;
        self.out.counts.adsb_rows_dropped = self
            .out
            .counts
            .adsb_rows_dropped
            .checked_add(
                u64::try_from(decoded.dropped_ordinals.len())
                    .map_err(|_| AdapterError::CountOverflow)?,
            )
            .ok_or(AdapterError::CountOverflow)?;
        self.out.counts.adsb_source_time_regressions = self
            .out
            .counts
            .adsb_source_time_regressions
            .saturating_add(u64::from(decoded.source_time_regressions));
        let frame = adsb_metadata_frame(&decoded.frame);
        for &ordinal in &decoded.dropped_ordinals {
            quarantine_item(
                &mut self.quarantine_queue,
                &mut self.out.quarantine,
                &frame,
                adsb_row_locator(ordinal)?,
                REASON_SURVEILLANCE_INVALID,
                1,
                1,
                self.conversion_started,
                Instant::now(),
            )?;
        }
        Ok(())
    }

    fn account_ordered_adsb_overflow(
        &mut self,
        frame: &RecordedFrame,
        rows: usize,
    ) -> Result<(), AdapterError> {
        self.out.counts.frames_adsb = self.out.counts.frames_adsb.saturating_add(1);
        self.out.counts.adsb_rows_in = self
            .out
            .counts
            .adsb_rows_in
            .checked_add(u64::try_from(rows).map_err(|_| AdapterError::CountOverflow)?)
            .ok_or(AdapterError::CountOverflow)?;
        self.out.counts.adsb_rows_over_capacity = self
            .out
            .counts
            .adsb_rows_over_capacity
            .saturating_add(u64::try_from(rows).map_err(|_| AdapterError::CountOverflow)?);
        for ordinal in 0..rows {
            quarantine_item(
                &mut self.quarantine_queue,
                &mut self.out.quarantine,
                frame,
                adsb_row_locator(ordinal)?,
                REASON_RESOURCE_LIMIT,
                1,
                1,
                self.conversion_started,
                Instant::now(),
            )?;
        }
        Ok(())
    }

    fn admit_frame(
        &mut self,
        frame: &RecordedFrame,
        frame_started: Instant,
    ) -> Result<Option<i64>, AdapterError> {
        if frame.kind != oa_feed::Kind::Message {
            self.out.counts.nonmessage_frames_refused =
                self.out.counts.nonmessage_frames_refused.saturating_add(1);
            let observed = u32::try_from(frame.payload.len()).unwrap_or(u32::MAX);
            self.quarantine_frame(frame, REASON_INPUT_INVALID, observed, frame_started)?;
            return Ok(None);
        }
        if frame.payload.len() > oa_feed::MAX_PAYLOAD {
            self.out.counts.invalid_frame_metadata =
                self.out.counts.invalid_frame_metadata.saturating_add(1);
            let observed =
                u32::try_from(frame.payload.len()).map_err(|_| AdapterError::WorkBudget)?;
            self.quarantine_frame(frame, REASON_RESOURCE_LIMIT, observed, frame_started)?;
            return Ok(None);
        }
        let issue_receipt_ns = match issue_cutoff(frame.receipt_ns) {
            Ok(value) => value,
            Err(refusal) => {
                record_cutoff_refusal(&mut self.out.counts, refusal);
                if frame.source == RecordingSource::Adsb {
                    if let Ok(rows) = oa_adsb::payload_record_count(&frame.payload) {
                        let rows = u64::try_from(rows).map_err(|_| AdapterError::CountOverflow)?;
                        self.out.counts.adsb_rows_in = self
                            .out
                            .counts
                            .adsb_rows_in
                            .checked_add(rows)
                            .ok_or(AdapterError::CountOverflow)?;
                        self.out.counts.adsb_rows_dropped = self
                            .out
                            .counts
                            .adsb_rows_dropped
                            .checked_add(rows)
                            .ok_or(AdapterError::CountOverflow)?;
                    }
                }
                self.quarantine_frame(
                    frame,
                    REASON_INPUT_INVALID,
                    frame.payload.len() as u32,
                    frame_started,
                )?;
                return Ok(None);
            }
        };
        if frame.source != RecordingSource::Adsb && self.out.events.len() >= self.max_events {
            self.out.counts.unprocessed_frames =
                self.out.counts.unprocessed_frames.saturating_add(1);
            self.quarantine_frame(
                frame,
                REASON_RESOURCE_LIMIT,
                frame.payload.len() as u32,
                frame_started,
            )?;
            return Ok(None);
        }
        Ok(Some(issue_receipt_ns))
    }

    fn quarantine_frame(
        &mut self,
        frame: &RecordedFrame,
        reason: u16,
        observed: u32,
        frame_started: Instant,
    ) -> Result<bool, AdapterError> {
        quarantine_item(
            &mut self.quarantine_queue,
            &mut self.out.quarantine,
            frame,
            QUARANTINE_FRAME_ROW_LOCATOR,
            reason,
            observed,
            oa_feed::MAX_PAYLOAD as u32,
            self.conversion_started,
            frame_started,
        )
    }

    fn adapt_frame(
        &mut self,
        frame: &RecordedFrame,
        issue_receipt_ns: i64,
        frame_started: Instant,
    ) -> Result<(), AdapterError> {
        match frame.source {
            RecordingSource::Adsb => {
                self.out.counts.frames_adsb = self.out.counts.frames_adsb.saturating_add(1);
                let mut quarantine = std::mem::take(&mut self.out.quarantine);
                let result = adapt_adsb_frame(
                    frame,
                    AdsbFrameContext {
                        frame,
                        issue_receipt_ns,
                        adsb_centre: self.adsb_centre,
                        max_events: self.max_events,
                        next_sequence: &mut self.next_surveillance_sequence,
                        quarantine_queue: &mut self.quarantine_queue,
                        quarantine: &mut quarantine,
                        conversion_started: self.conversion_started,
                        frame_started,
                        out: &mut self.out,
                        quality_cache: self.quality_cache,
                    },
                );
                self.out.quarantine = quarantine;
                result
            }
            RecordingSource::Sfdps => {
                self.initialize_sfdps_state()?;
                self.out.counts.frames_sfdps = self.out.counts.frames_sfdps.saturating_add(1);
                let mut quarantine = std::mem::take(&mut self.out.quarantine);
                let result = adapt_sfdps_frame(
                    frame,
                    issue_receipt_ns,
                    self.max_events,
                    &mut self.next_flight_sequence,
                    self.parser.as_mut().ok_or(AdapterError::UnsupportedEvent)?,
                    self.sfdps_decoder
                        .as_mut()
                        .ok_or(AdapterError::UnsupportedEvent)?,
                    &mut self.quarantine_queue,
                    &mut quarantine,
                    self.conversion_started,
                    frame_started,
                    &mut self.out,
                );
                self.out.quarantine = quarantine;
                result
            }
        }
    }

    fn initialize_sfdps_state(&mut self) -> Result<(), AdapterError> {
        if self.parser.is_none() {
            self.parser = Some(
                Parser::new(XmlLimits {
                    max_input_bytes: oa_feed::MAX_PAYLOAD,
                    max_elements: 262_144,
                    max_attributes: 524_288,
                    max_text_nodes: 262_144,
                    ..XmlLimits::default()
                })
                .map_err(|_| AdapterError::UnsupportedEvent)?,
            );
        }
        if self.sfdps_decoder.is_none() {
            let mut fixm_limits = FixmLimits::new(oa_sealed::sealed_drop_window());
            fixm_limits.max_elements = 262_144;
            self.sfdps_decoder = Some(Decoder::new(fixm_limits));
        }
        Ok(())
    }

    fn finish(self) -> Result<RecordedAdaptation, AdapterError> {
        let mut out = self.out;
        let mut quarantine_queue = self.quarantine_queue;
        finish_recorded_adaptation(&mut out, &mut quarantine_queue, self.conversion_started)?;
        Ok(out)
    }
}

fn finish_recorded_adaptation(
    out: &mut RecordedAdaptation,
    quarantine_queue: &mut QuarantineQueue,
    conversion_started: Instant,
) -> Result<(), AdapterError> {
    out.counts.candidate_events_before_receipt_filter =
        u64::try_from(out.events.len()).map_err(|_| AdapterError::CountOverflow)?;
    sort_and_validate_receipt_groups_with_quarantine(out, quarantine_queue, conversion_started)?;
    out.counts.events_emitted =
        u64::try_from(out.events.len()).map_err(|_| AdapterError::CountOverflow)?;
    out.quarantine_stats = [
        oa_quarantine::source_stats(&*quarantine_queue, InputSource::FlightData)
            .map_err(|_| AdapterError::WorkBudget)?,
        oa_quarantine::source_stats(&*quarantine_queue, InputSource::Surveillance)
            .map_err(|_| AdapterError::WorkBudget)?,
        oa_quarantine::source_stats(&*quarantine_queue, InputSource::Adaptation)
            .map_err(|_| AdapterError::WorkBudget)?,
    ];
    Ok(())
}

/// Decode one archive ADS-B message into bounded copied rows retaining original row ordinals.
/// OAF1 producers sort reports and stamp the first report as the header time; each decoded archive
/// row is checked against that lower bound before a streaming watermark may commit it.
pub(crate) fn decode_ordered_adsb_frame(
    frame: &RecordedFrame,
) -> Result<DecodedAdsbFrameRows, AdapterError> {
    if frame.source != RecordingSource::Adsb || frame.kind != oa_feed::Kind::Message {
        return Err(AdapterError::InvalidField);
    }
    if issue_cutoff(frame.receipt_ns).is_err() {
        return Err(AdapterError::InvalidField);
    }
    let declared_rows =
        oa_adsb::payload_record_count(&frame.payload).map_err(|_| AdapterError::InvalidField)?;
    if declared_rows > oa_adsb::MAX_ROWS_PER_FRAME.max(oa_adsb::LEGACY_MAX_ROWS) {
        return Err(AdapterError::WorkBudget);
    }
    let mut reports = Reports::default();
    let mut dropped_ordinals = Vec::new();
    dropped_ordinals
        .try_reserve_exact(declared_rows)
        .map_err(|_| AdapterError::AllocationRefused)?;
    let decoded = decode_payload_lenient_with_dropped(&frame.payload, &mut reports, |ordinal| {
        dropped_ordinals.push(ordinal)
    })
    .map_err(|_| AdapterError::InvalidField)?;
    if decoded.records != declared_rows || decoded.dropped != dropped_ordinals.len() {
        return Err(AdapterError::WorkBudget);
    }
    let source_time_regressions = has_source_time_regression(&reports.time_ns);
    let mut rows = Vec::new();
    rows.try_reserve_exact(decoded.kept)
        .map_err(|_| AdapterError::AllocationRefused)?;
    let metadata = DecodedAdsbFrameMetadata {
        stream_index: frame.stream_index,
        frame_sequence: frame.sequence,
        receipt_ns: frame.receipt_ns,
        jms_timestamp_ms: frame.jms_timestamp_ms,
        mono_ns: frame.mono_ns,
        oaf_flags: frame.oaf_flags,
        byte_offset: frame.byte_offset,
        skipped_before: frame.skipped_before,
        payload_len: frame.payload.len(),
    };
    let mut dropped_cursor = 0;
    for ordinal in 0..declared_rows {
        if dropped_ordinals.get(dropped_cursor) == Some(&ordinal) {
            dropped_cursor += 1;
            continue;
        }
        let row =
            reports_row(&reports, ordinal - dropped_cursor).ok_or(AdapterError::WorkBudget)?;
        rows.push(DecodedAdsbRow {
            row,
            source_ordinal: ordinal,
            frame: metadata,
        });
    }
    Ok(DecodedAdsbFrameRows {
        frame: metadata,
        declared_rows,
        dropped_ordinals,
        source_time_regressions,
        rows,
    })
}

/// Preserve the existing dropped-row quarantine path for a source-time-decoded ADS-B frame.
/// All dropped ordinals from the frame share one bounded quarantine queue, just as in the original
/// whole-frame adapter, and retain the original byte offset and row locator.
pub(crate) fn account_ordered_adsb_drops(
    decoded: &DecodedAdsbFrameRows,
) -> Result<RecordedAdaptation, AdapterError> {
    let payload_bytes =
        u64::try_from(decoded.frame.payload_len).map_err(|_| AdapterError::WorkBudget)?;
    let mut out = RecordedAdaptation {
        events: Vec::new(),
        provenance: Vec::new(),
        counts: zero_recorded_adapter_counts(),
        recording: RecordingCounts {
            total_frames: 1,
            total_bytes: payload_bytes,
            total_decoded_bytes: payload_bytes,
            ..RecordingCounts::default()
        },
        quarantine: Vec::new(),
        quarantine_stats: zero_quarantine_stats(),
    };
    out.counts.frames_adsb = 1;
    out.counts.adsb_rows_in =
        u64::try_from(decoded.declared_rows).map_err(|_| AdapterError::CountOverflow)?;
    out.counts.adsb_rows_dropped =
        u64::try_from(decoded.dropped_ordinals.len()).map_err(|_| AdapterError::CountOverflow)?;
    out.counts.adsb_source_time_regressions = u64::from(decoded.source_time_regressions);
    out.quarantine
        .try_reserve_exact(decoded.dropped_ordinals.len())
        .map_err(|_| AdapterError::AllocationRefused)?;
    let frame = adsb_metadata_frame(&decoded.frame);
    let mut queue = queue_new();
    let conversion_started = Instant::now();
    for &ordinal in &decoded.dropped_ordinals {
        let row_locator = adsb_row_locator(ordinal)?;
        quarantine_item(
            &mut queue,
            &mut out.quarantine,
            &frame,
            row_locator,
            REASON_SURVEILLANCE_INVALID,
            1,
            1,
            conversion_started,
            Instant::now(),
        )?;
    }
    out.quarantine_stats = [
        oa_quarantine::source_stats(&queue, InputSource::FlightData)
            .map_err(|_| AdapterError::WorkBudget)?,
        oa_quarantine::source_stats(&queue, InputSource::Surveillance)
            .map_err(|_| AdapterError::WorkBudget)?,
        oa_quarantine::source_stats(&queue, InputSource::Adaptation)
            .map_err(|_| AdapterError::WorkBudget)?,
    ];
    Ok(out)
}

/// Adapt one decoder-issued ADS-B row through the shared measurement and publication path.
/// Streaming callers invoke it only after the receive watermark reaches its merge key.
pub(crate) fn adapt_ordered_adsb_row(
    context: OrderedAdsbRowContext<'_>,
) -> Result<RecordedAdaptation, AdapterError> {
    let OrderedAdsbRowContext {
        row,
        centre,
        max_events,
        sequence_starts,
        quality_cache,
    } = context;
    let _ = u32::try_from(row.source_ordinal).map_err(|_| AdapterError::WorkBudget)?;
    adsb_row_locator(row.source_ordinal)?;
    let frame = adsb_metadata_frame(&row.frame);
    let payload_bytes = u64::try_from(
        oa_adsb::PAYLOAD_HEADER_LEN
            .checked_add(oa_adsb::RECORD_LEN)
            .ok_or(AdapterError::WorkBudget)?,
    )
    .map_err(|_| AdapterError::WorkBudget)?;
    let recording = RecordingCounts {
        total_frames: 1,
        total_bytes: payload_bytes,
        total_decoded_bytes: payload_bytes,
        ..RecordingCounts::default()
    };
    let max_events = max_events.min(1);
    if max_events == 0 {
        return Err(AdapterError::ZeroCapacity);
    }
    if !crate::input::is_valid_centre_code(&centre) {
        return Err(AdapterError::InvalidCentre);
    }
    let mut out = RecordedAdaptation {
        events: Vec::new(),
        provenance: Vec::new(),
        counts: zero_recorded_adapter_counts(),
        recording,
        quarantine: Vec::new(),
        quarantine_stats: zero_quarantine_stats(),
    };
    out.events
        .try_reserve_exact(max_events.min(4096))
        .map_err(|_| AdapterError::AllocationRefused)?;
    out.provenance
        .try_reserve_exact(max_events.min(4096))
        .map_err(|_| AdapterError::AllocationRefused)?;
    let mut quarantine_queue = queue_new();
    let conversion_started = Instant::now();
    let frame_started = Instant::now();
    let issue_receipt_ns =
        issue_cutoff(frame.receipt_ns).map_err(|_| AdapterError::InvalidField)?;
    let mut next_sequence = sequence_starts[0];
    let mut reports = Reports::default();
    reports_push(&mut reports, &row.row);
    let mut quarantine = std::mem::take(&mut out.quarantine);
    let result = adapt_adsb_rows(
        reports,
        core::slice::from_ref(&row.source_ordinal),
        AdsbFrameContext {
            frame: &frame,
            issue_receipt_ns,
            adsb_centre: centre,
            max_events,
            next_sequence: &mut next_sequence,
            quarantine_queue: &mut quarantine_queue,
            quarantine: &mut quarantine,
            conversion_started,
            frame_started,
            out: &mut out,
            quality_cache,
        },
    );
    out.quarantine = quarantine;
    result?;
    finish_recorded_adaptation(&mut out, &mut quarantine_queue, conversion_started)?;
    if frame.byte_offset >= (1u64 << (64 - QUARANTINE_ITEM_SHIFT)) {
        return Err(AdapterError::WorkBudget);
    }
    Ok(out)
}

struct AdsbFrameContext<'a> {
    frame: &'a RecordedFrame,
    issue_receipt_ns: i64,
    adsb_centre: [u8; 4],
    max_events: usize,
    next_sequence: &'a mut u64,
    quarantine_queue: &'a mut QuarantineQueue,
    quarantine: &'a mut Vec<RecordedQuarantine>,
    conversion_started: Instant,
    frame_started: Instant,
    out: &'a mut RecordedAdaptation,
    quality_cache: &'a mut oa_track::adsb::AdsbQualityCache,
}

fn adapt_adsb_frame(
    frame: &RecordedFrame,
    context: AdsbFrameContext<'_>,
) -> Result<(), AdapterError> {
    let AdsbFrameContext {
        quarantine_queue,
        quarantine,
        conversion_started,
        frame_started,
        out,
        ..
    } = context;
    let rows = oa_adsb::payload_record_count(&frame.payload).ok();
    if let Some(rows) = rows {
        out.counts.adsb_rows_in = out
            .counts
            .adsb_rows_in
            .checked_add(u64::try_from(rows).map_err(|_| AdapterError::CountOverflow)?)
            .ok_or(AdapterError::CountOverflow)?;
    }
    out.counts.adsb_payload_refused = out.counts.adsb_payload_refused.saturating_add(1);
    quarantine_item(
        quarantine_queue,
        quarantine,
        frame,
        QUARANTINE_FRAME_ROW_LOCATOR,
        REASON_INPUT_INVALID,
        u32::try_from(frame.payload.len()).map_err(|_| AdapterError::WorkBudget)?,
        oa_feed::MAX_PAYLOAD as u32,
        conversion_started,
        frame_started,
    )?;
    Ok(())
}

// A7.2: one bounded record keeps raw source identity, ordinal, and validated clocks together.
#[derive(Clone, Copy)]
enum AdsbRowOutput {
    PositionPending,
    Position(oa_track::Measurement),
    Ground,
    GroundUnknown,
    Discarded,
}

struct AdmittedAdsbRow {
    row: oa_adsb::Row,
    source_ordinal: usize,
    frame_sequence: u64,
    issue_receipt_ns: i64,
    output: AdsbRowOutput,
}

struct AdmittedAdsbRows {
    rows: Vec<AdmittedAdsbRow>,
    position_count: usize,
}

impl AdmittedAdsbRow {
    fn source_order_key(&self) -> (i64, u64, usize) {
        (self.row.time_ns, self.frame_sequence, self.source_ordinal)
    }

    fn kind_order(&self) -> u8 {
        match self.output {
            AdsbRowOutput::PositionPending | AdsbRowOutput::Position(_) => 0,
            AdsbRowOutput::Ground => 1,
            AdsbRowOutput::GroundUnknown => 2,
            AdsbRowOutput::Discarded => 3,
        }
    }
}

fn adsb_row_locator(ordinal: usize) -> Result<u32, AdapterError> {
    u32::try_from(ordinal)
        .ok()
        .and_then(|value| value.checked_add(1))
        .filter(|value| *value < QUARANTINE_FRAME_ROW_LOCATOR)
        .ok_or(AdapterError::WorkBudget)
}

fn quarantine_adsb_row(
    context: &mut AdsbFrameContext<'_>,
    row_locator: u32,
    reason: u16,
) -> Result<(), AdapterError> {
    quarantine_item(
        context.quarantine_queue,
        context.quarantine,
        context.frame,
        row_locator,
        reason,
        1,
        1,
        context.conversion_started,
        context.frame_started,
    )?;
    Ok(())
}

fn reserve_report_columns(reports: &mut Reports, count: usize) -> Result<(), AdapterError> {
    reports
        .icao
        .try_reserve_exact(count)
        .map_err(|_| AdapterError::AllocationRefused)?;
    reports
        .time_ns
        .try_reserve_exact(count)
        .map_err(|_| AdapterError::AllocationRefused)?;
    reports
        .lat_e7
        .try_reserve_exact(count)
        .map_err(|_| AdapterError::AllocationRefused)?;
    reports
        .lon_e7
        .try_reserve_exact(count)
        .map_err(|_| AdapterError::AllocationRefused)?;
    Ok(())
}

/// The output a decoded row is admitted as: a pending position (altitude or none), explicit ground
/// evidence, or ground-unknown evidence. A stale row is a position like any other.
fn classify_adsb_row(
    context: &mut AdsbFrameContext<'_>,
    row: &oa_adsb::Row,
    ordinal: usize,
) -> Result<AdsbRowOutput, AdapterError> {
    let class = adsb_ground_class(row.flags, row.baro_alt_ft, row.category);
    Ok(match class {
        AdsGroundClass::Ground => {
            context.out.counts.adsb_ground_excluded =
                context.out.counts.adsb_ground_excluded.saturating_add(1);
            let contradicted =
                row.gs_dkt != NONE_U16 && row.gs_dkt > GROUND_SPEED_CONTRADICTION_DKT;
            if !ground_unknown_row_identity_is_usable(row) {
                quarantine_adsb_row(
                    context,
                    adsb_row_locator(ordinal)?,
                    REASON_SURVEILLANCE_INVALID,
                )?;
                AdsbRowOutput::Discarded
            } else if contradicted {
                // A ground flag with a speed no surface movement reaches: unknown, not ground.
                context.out.counts.adsb_ground_contradicted = context
                    .out
                    .counts
                    .adsb_ground_contradicted
                    .saturating_add(1);
                AdsbRowOutput::GroundUnknown
            } else {
                AdsbRowOutput::Ground
            }
        }
        AdsGroundClass::SurfaceOrObstacle => {
            context.out.counts.adsb_surface_obstacle_no_baro = context
                .out
                .counts
                .adsb_surface_obstacle_no_baro
                .saturating_add(1);
            if ground_unknown_row_identity_is_usable(row) {
                AdsbRowOutput::GroundUnknown
            } else {
                context.out.counts.adsb_unknown_ground_refused = context
                    .out
                    .counts
                    .adsb_unknown_ground_refused
                    .saturating_add(1);
                AdsbRowOutput::Discarded
            }
        }
        AdsGroundClass::Airborne | AdsGroundClass::AirborneNoBaro => AdsbRowOutput::PositionPending,
    })
}

fn admit_adsb_reports(
    reports: &Reports,
    source_ordinals: &[usize],
    context: &mut AdsbFrameContext<'_>,
) -> Result<AdmittedAdsbRows, AdapterError> {
    let row_count = reports_len(reports);
    if row_count != source_ordinals.len() {
        return Err(AdapterError::WorkBudget);
    }
    let mut rows = Vec::new();
    rows.try_reserve_exact(row_count)
        .map_err(|_| AdapterError::AllocationRefused)?;
    for index in 0..row_count {
        let row = reports_row(reports, index).ok_or(AdapterError::WorkBudget)?;
        let ordinal = *source_ordinals.get(index).ok_or(AdapterError::WorkBudget)?;
        if row.time_ns > context.frame.receipt_ns {
            context.out.counts.source_after_receipt =
                context.out.counts.source_after_receipt.saturating_add(1);
            context.out.counts.adsb_source_after_receipt = context
                .out
                .counts
                .adsb_source_after_receipt
                .saturating_add(1);
        }
        // One bound on every path: a row stamped more than 2 s after its receipt is refused.
        let ahead = row.time_ns.saturating_sub(context.frame.receipt_ns);
        let cutoff = if ahead > MAX_SOURCE_AHEAD_NS {
            context.out.counts.adsb_source_ahead_refused = context
                .out
                .counts
                .adsb_source_ahead_refused
                .saturating_add(1);
            context.out.counts.invalid_position_rows =
                context.out.counts.invalid_position_rows.saturating_add(1);
            quarantine_adsb_row(context, adsb_row_locator(ordinal)?, REASON_INPUT_INVALID)?;
            continue;
        } else {
            issue_cutoff(row.time_ns)
        };
        let issue_receipt_ns = match cutoff {
            Ok(issue_ns) => issue_ns.max(context.issue_receipt_ns),
            Err(reason) => {
                record_cutoff_refusal(&mut context.out.counts, reason);
                context.out.counts.invalid_position_rows =
                    context.out.counts.invalid_position_rows.saturating_add(1);
                quarantine_adsb_row(context, adsb_row_locator(ordinal)?, REASON_INPUT_INVALID)?;
                continue;
            }
        };
        if let Some(count) = context
            .out
            .counts
            .adsb_native_flag_values
            .get_mut(usize::from(row.flags))
        {
            *count = count.saturating_add(1);
        }
        if let Some(count) = context
            .out
            .counts
            .adsb_native_source_values
            .get_mut(usize::from(row.source))
        {
            *count = count.saturating_add(1);
        }
        let output = classify_adsb_row(context, &row, ordinal)?;
        rows.push(AdmittedAdsbRow {
            row,
            source_ordinal: ordinal,
            frame_sequence: context.frame.sequence,
            issue_receipt_ns,
            output,
        });
    }
    rows.sort_unstable_by_key(|row| (row.kind_order(), row.source_order_key()));
    let position_count = rows
        .iter()
        .take_while(|row| matches!(row.output, AdsbRowOutput::PositionPending))
        .count();
    Ok(AdmittedAdsbRows {
        rows,
        position_count,
    })
}

fn has_source_time_regression(source_times: &[i64]) -> bool {
    source_times
        .windows(2)
        .any(|pair| matches!(pair, [before, after] if after < before))
}

/// The accuracy the adapter's measurement carries, in the event's fixed point: per-axis 1-sigma
/// position and velocity from the covariances, the velocity lag, and the 91.227 flag. `None` when
/// a value cannot be represented inside the event's bounds.
fn accuracy_of(measurement: &oa_track::Measurement) -> Option<PositionAccuracy> {
    let to_milli = |variance: f32| {
        let sigma = oa_ieee::sqrt(f64::from(variance));
        let milli = oa_ieee::round(sigma * 1_000.0);
        (milli.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&milli)).then_some(milli as u32)
    };
    let has_velocity = measurement.flags & oa_track::M_HAS_VEL != 0;
    let lag_ms = oa_ieee::round(f64::from(measurement.vel_lag_s) * 1_000.0);
    let accuracy = PositionAccuracy {
        pos_sigma_mm: to_milli(measurement.pos_cov_m2[0])?,
        vel_sigma_mmps: if has_velocity {
            to_milli(measurement.vel_cov_m2s2[0])?
        } else {
            0
        },
        vel_lag_ms: if has_velocity && lag_ms >= 0.0 && lag_ms <= f64::from(u32::MAX) {
            lag_ms as u32
        } else {
            0
        },
        has_velocity,
        low_quality: measurement.flags & oa_track::M_LOW_QUALITY != 0,
    };
    accuracy.is_valid().then_some(accuracy)
}

fn publish_adsb_measurement(
    context: &mut AdsbFrameContext<'_>,
    measurement: &oa_track::Measurement,
    source_row: oa_adsb::Row,
    source_ordinal: usize,
    issue_receipt_ns: i64,
) -> Result<(), AdapterError> {
    let locator = adsb_row_locator(source_ordinal)?;
    let has_velocity = measurement.flags & oa_track::M_HAS_VEL != 0;
    if !has_velocity {
        // Tracked on position alone; the tracker takes no velocity from this report.
        context.out.counts.adsb_velocity_unavailable = context
            .out
            .counts
            .adsb_velocity_unavailable
            .saturating_add(1);
    }
    let velocity = if has_velocity {
        fixed_mmps(measurement.vel_east_mps).zip(fixed_mmps(measurement.vel_north_mps))
    } else {
        Some((0, 0))
    };
    let (Some((east_mmps, north_mmps)), Some(accuracy)) = (velocity, accuracy_of(measurement))
    else {
        context.out.counts.invalid_position_rows =
            context.out.counts.invalid_position_rows.saturating_add(1);
        return quarantine_adsb_row(context, locator, REASON_SURVEILLANCE_INVALID);
    };
    // Only a usable barometric altitude is published. A geometric altitude (flagged by the
    // adapter) or an out-of-range barometric one leaves the position altitude-unknown, and the
    // vertical rate, which pairs with the altitude, is dropped with it.
    let baro_alt_ft = (measurement.alt_ft != oa_track::NONE_I32
        && measurement.flags & oa_track::M_ALT_GEOMETRIC == 0
        && usable_adsb_altitude(measurement.alt_ft))
    .then_some(measurement.alt_ft);
    let position = RecordedPosition {
        receipt_ns: issue_receipt_ns,
        source_ns: measurement.toa_ns,
        sequence: *context.next_sequence,
        address: measurement.addr,
        identity: RecordedIdentity::Unknown,
        centre: context.adsb_centre,
        latitude_e7: measurement.lat_e7,
        longitude_e7: measurement.lon_e7,
        altitude_ft: baro_alt_ft,
        east_mmps,
        north_mmps,
        vertical_rate_fpm: baro_alt_ft
            .and((measurement.vrate_fpm != oa_track::NONE_I32).then_some(measurement.vrate_fpm)),
        accuracy,
        // The adapter reads the row's squawk (`oa_adsb::squawk_code`); an invalid one is already
        // `NO_IDENT` there and counted in its stats.
        squawk: (measurement.ident != oa_track::NO_IDENT).then_some(measurement.ident),
    };
    let adapted = adapt_positions(core::slice::from_ref(&position), 1)?;
    context.out.counts.adsb_unknown_gufi_positions = context
        .out
        .counts
        .adsb_unknown_gufi_positions
        .saturating_add(adapted.counts.unknown_identity);
    let Some(mut event) = adapted.events.into_iter().next() else {
        context.out.counts.invalid_position_rows =
            context.out.counts.invalid_position_rows.saturating_add(1);
        return quarantine_adsb_row(context, locator, REASON_SURVEILLANCE_INVALID);
    };
    event.input_receipt_ns = adsb_raw_admission_receipt(context.frame, measurement.toa_ns);
    commit_adsb_event(
        context,
        attach_adsb_callsign(event, source_row.callsign),
        source_row,
        source_ordinal,
    )
}

fn publish_adsb_state(
    context: &mut AdsbFrameContext<'_>,
    row: oa_adsb::Row,
    source_ordinal: usize,
    issue_receipt_ns: i64,
    kind: EventKind,
) -> Result<(), AdapterError> {
    commit_adsb_event(
        context,
        NormalizedEvent {
            receipt_ns: issue_receipt_ns,
            input_receipt_ns: adsb_raw_admission_receipt(context.frame, row.time_ns),
            source_ns: row.time_ns,
            sequence: *context.next_sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: row.icao,
            },
            centre: context.adsb_centre,
            kind,
        },
        row,
        source_ordinal,
    )
}

fn commit_adsb_event(
    context: &mut AdsbFrameContext<'_>,
    mut event: NormalizedEvent,
    row: oa_adsb::Row,
    source_ordinal: usize,
) -> Result<(), AdapterError> {
    let locator = adsb_row_locator(source_ordinal)?;
    let address = event.identity.aircraft_address;
    if event.source != SourceKind::Surveillance
        || event.identity.flight_gufi != 0
        || address == 0
        || address > oa_track::MAX_AIRCRAFT_ADDRESS
        || oa_adsb::is_reserved_address(address)
        || !crate::input::is_valid_centre_code(&event.centre)
        || event.receipt_ns < 0
        || event.input_receipt_ns < 0
        || event.source_ns < 0
        || event.source_ns > event.input_receipt_ns
        || event.input_receipt_ns > event.receipt_ns
        || !matches!(
            event.kind,
            EventKind::Position { .. } | EventKind::Ground | EventKind::GroundUnknown
        )
    {
        context.out.counts.invalid_position_rows =
            context.out.counts.invalid_position_rows.saturating_add(1);
        return quarantine_adsb_row(context, locator, REASON_SURVEILLANCE_INVALID);
    }
    if context.out.events.len() >= context.max_events {
        context.out.counts.output_capacity_refusals = context
            .out
            .counts
            .output_capacity_refusals
            .saturating_add(1);
        return quarantine_adsb_row(context, locator, REASON_RESOURCE_LIMIT);
    }
    let next = context
        .next_sequence
        .checked_add(1)
        .ok_or(AdapterError::CountOverflow)?;
    let emitted_item_ordinal =
        u32::try_from(source_ordinal).map_err(|_| AdapterError::CountOverflow)?;
    event.sequence = *context.next_sequence;
    context
        .out
        .events
        .try_reserve(1)
        .map_err(|_| AdapterError::AllocationRefused)?;
    context
        .out
        .provenance
        .try_reserve(1)
        .map_err(|_| AdapterError::AllocationRefused)?;
    context.out.events.push(event);
    let frame = context.frame;
    context.out.provenance.push(EventProvenance {
        source: frame.source,
        stream_index: frame.stream_index,
        frame_sequence: frame.sequence,
        input_receipt_ns: frame.receipt_ns,
        jms_timestamp_ms: frame.jms_timestamp_ms,
        mono_ns: frame.mono_ns,
        oaf_flags: frame.oaf_flags,
        frame_byte_offset: frame.byte_offset,
        skipped_before: frame.skipped_before,
        emitted_item_ordinal,
        native_flags: u32::from(row.flags),
        native_source: [row.source, 0],
    });
    *context.next_sequence = next;
    Ok(())
}

/// OAF1 headers bound rows from below; OAF2 filters rows after the header. Preserve that raw
/// per-row admission clock separately from the issue cutoff and frame-level provenance.
fn adsb_raw_admission_receipt(frame: &RecordedFrame, source_ns: i64) -> i64 {
    frame.receipt_ns.max(source_ns)
}

// Decoded rows have already passed the ADS-B position and address domain checks.
fn ground_unknown_row_identity_is_usable(row: &oa_adsb::Row) -> bool {
    row.icao != 0
        && row.icao <= oa_track::MAX_AIRCRAFT_ADDRESS
        && !oa_adsb::is_reserved_address(row.icao)
}

fn adapt_adsb_rows(
    reports: Reports,
    decoded_source_ordinals: &[usize],
    mut context: AdsbFrameContext<'_>,
) -> Result<(), AdapterError> {
    if has_source_time_regression(&reports.time_ns) {
        context.out.counts.adsb_source_time_regressions = context
            .out
            .counts
            .adsb_source_time_regressions
            .saturating_add(1);
    }
    let mut admitted = admit_adsb_reports(&reports, decoded_source_ordinals, &mut context)?;
    let position_rows = admitted
        .rows
        .get(..admitted.position_count)
        .ok_or(AdapterError::WorkBudget)?;
    let mut position_reports = Reports::default();
    reserve_report_columns(&mut position_reports, admitted.position_count)?;
    for row in position_rows {
        reports_push(&mut position_reports, &row.row);
    }
    let (measurements, stats) = oa_track::adsb::adsb_measurements_with_cache_indexed(
        &position_reports,
        &oa_track::adsb::LIVE_ADSB_CONFIG,
        context.quality_cache,
    );
    for (dst, src) in context
        .out
        .counts
        .adsb_quality_removed
        .iter_mut()
        .zip(stats.removed)
    {
        *dst = dst.saturating_add(src);
    }
    context.out.counts.quality_cache_full = context
        .out
        .counts
        .quality_cache_full
        .saturating_add(stats.quality_state_capacity_refused);
    context.out.counts.adsb_squawk_invalid = context
        .out
        .counts
        .adsb_squawk_invalid
        .saturating_add(stats.squawk_invalid);
    context.out.counts.adsb_rows_order_refused = context
        .out
        .counts
        .adsb_rows_order_refused
        .saturating_add(stats.quality_state_order_refused);
    // The indexed result addresses the same metadata-bearing position prefix; duplicate geometry
    // cannot substitute a neighboring report's original ordinal or callsign.
    for (index, measurement) in measurements {
        let row = admitted
            .rows
            .get_mut(index)
            .ok_or(AdapterError::WorkBudget)?;
        if !matches!(row.output, AdsbRowOutput::PositionPending) {
            return Err(AdapterError::WorkBudget);
        }
        row.output = AdsbRowOutput::Position(measurement);
    }
    for row in admitted.rows.iter_mut().take(admitted.position_count) {
        if matches!(row.output, AdsbRowOutput::PositionPending) {
            // The decoder admits only rows with a readable, in-range position. A tracker-quality
            // refusal can still clear ground evidence for this valid raw observation, but it does
            // not admit the row to tracking.
            row.output = if ground_unknown_row_identity_is_usable(&row.row) {
                AdsbRowOutput::GroundUnknown
            } else {
                AdsbRowOutput::Discarded
            };
        }
    }
    admitted
        .rows
        .sort_unstable_by_key(AdmittedAdsbRow::source_order_key);
    for row in admitted.rows {
        match row.output {
            AdsbRowOutput::Position(measurement) => publish_adsb_measurement(
                &mut context,
                &measurement,
                row.row,
                row.source_ordinal,
                row.issue_receipt_ns,
            )?,
            AdsbRowOutput::Ground => publish_adsb_state(
                &mut context,
                row.row,
                row.source_ordinal,
                row.issue_receipt_ns,
                EventKind::Ground,
            )?,
            AdsbRowOutput::GroundUnknown => publish_adsb_state(
                &mut context,
                row.row,
                row.source_ordinal,
                row.issue_receipt_ns,
                EventKind::GroundUnknown,
            )?,
            AdsbRowOutput::PositionPending => return Err(AdapterError::WorkBudget),
            AdsbRowOutput::Discarded => {}
        }
    }
    Ok(())
}

/// Refuses any decoded FIXM timestamp whose discarded sub-millisecond digits carry information.
/// `oa-fixm` intentionally returns Unix milliseconds; this guard prevents its documented
/// fractional truncation from becoming a silent source-clock repair at this boundary.
fn has_submillisecond_flight_timestamp(doc: &oa_xml::Doc<'_>, input: &[u8]) -> bool {
    for (element, &name_span) in doc.elem_name.iter().enumerate() {
        if oa_xml::span_bytes(input, name_span).ok() != Some(b"flight".as_slice()) {
            continue;
        }
        let Some(&first) = doc.elem_first_attr.get(element) else {
            continue;
        };
        let Some(&count) = doc.elem_attr_count.get(element) else {
            continue;
        };
        let first = first.0 as usize;
        let end = first
            .saturating_add(count as usize)
            .min(doc.attr_name.len());
        for index in first..end {
            if doc
                .attr_prefix
                .get(index)
                .is_some_and(|prefix| prefix.len != 0)
            {
                continue;
            }
            let Some(&attr_name) = doc.attr_name.get(index) else {
                continue;
            };
            if oa_xml::span_bytes(input, attr_name).ok() != Some(b"timestamp".as_slice()) {
                continue;
            }
            let Some(&value_span) = doc.attr_value.get(index) else {
                continue;
            };
            let mut value = [0u8; 64];
            let Ok(len) =
                oa_xml::decode_into(value_span, input, &mut value, oa_xml::SpanKind::AttrValue)
            else {
                continue;
            };
            let Some(bytes) = value.get(..len) else {
                continue;
            };
            let Some(dot) = bytes.iter().position(|&byte| byte == b'.') else {
                continue;
            };
            let Some(z) = bytes.iter().position(|&byte| byte == b'Z') else {
                continue;
            };
            if z > dot + 4
                && bytes
                    .get(dot + 4..z)
                    .is_some_and(|fraction| fraction.iter().any(|&digit| digit != b'0'))
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
fn sort_and_validate_receipt_groups(out: &mut RecordedAdaptation) -> Result<(), AdapterError> {
    let mut queue = queue_new();
    sort_and_validate_receipt_groups_with_quarantine(out, &mut queue, Instant::now())
}

fn sort_and_validate_receipt_groups_with_quarantine(
    out: &mut RecordedAdaptation,
    quarantine_queue: &mut QuarantineQueue,
    clock_origin: Instant,
) -> Result<(), AdapterError> {
    use crate::surveillance::MAX_FRAME_GAP_NS;
    if out.events.len() != out.provenance.len() {
        return Err(AdapterError::UnsupportedEvent);
    }
    let mut order = Vec::new();
    order
        .try_reserve_exact(out.events.len())
        .map_err(|_| AdapterError::AllocationRefused)?;
    order.extend(0..out.events.len());
    let key = |index: usize| match (out.events.get(index), out.provenance.get(index)) {
        (Some(event), Some(provenance)) => (
            event.receipt_ns,
            event.source,
            event.sequence,
            provenance.input_receipt_ns,
            provenance.frame_sequence,
            provenance.stream_index,
            provenance.frame_byte_offset,
            provenance.emitted_item_ordinal,
        ),
        _ => (
            i64::MAX,
            SourceKind::Adaptation,
            u64::MAX,
            i64::MAX,
            u64::MAX,
            u8::MAX,
            u64::MAX,
            u32::MAX,
        ),
    };
    order.sort_unstable_by_key(|index| key(*index));
    let event_len = out.events.len();
    for i in 0..event_len {
        let Some(&mapped) = order.get(i) else {
            return Err(AdapterError::UnsupportedEvent);
        };
        if mapped == i {
            continue;
        }
        let saved_event = *out.events.get(i).ok_or(AdapterError::UnsupportedEvent)?;
        let saved_provenance = *out
            .provenance
            .get(i)
            .ok_or(AdapterError::UnsupportedEvent)?;
        let mut current = i;
        loop {
            let next = *order.get(current).ok_or(AdapterError::UnsupportedEvent)?;
            if next >= event_len {
                return Err(AdapterError::UnsupportedEvent);
            }
            if next == i {
                *out.events
                    .get_mut(current)
                    .ok_or(AdapterError::UnsupportedEvent)? = saved_event;
                *out.provenance
                    .get_mut(current)
                    .ok_or(AdapterError::UnsupportedEvent)? = saved_provenance;
                *order
                    .get_mut(current)
                    .ok_or(AdapterError::UnsupportedEvent)? = current;
                break;
            }
            let next_event = *out.events.get(next).ok_or(AdapterError::UnsupportedEvent)?;
            let next_provenance = *out
                .provenance
                .get(next)
                .ok_or(AdapterError::UnsupportedEvent)?;
            *out.events
                .get_mut(current)
                .ok_or(AdapterError::UnsupportedEvent)? = next_event;
            *out.provenance
                .get_mut(current)
                .ok_or(AdapterError::UnsupportedEvent)? = next_provenance;
            *order
                .get_mut(current)
                .ok_or(AdapterError::UnsupportedEvent)? = current;
            current = next;
        }
    }
    let mut start = 0usize;
    let mut write = 0usize;
    let mut previous_receipt = None;
    while start < event_len {
        let receipt = out
            .events
            .get(start)
            .ok_or(AdapterError::UnsupportedEvent)?
            .receipt_ns;
        let mut end = start + 1;
        while end < event_len
            && out
                .events
                .get(end)
                .is_some_and(|event| event.receipt_ns == receipt)
        {
            end += 1;
        }
        let group_len = end - start;
        // Each gap is measured from the last group seen, accepted or not, so one outage refuses
        // the one group that follows it and is counted once; it does not refuse the rest.
        let previous_seen = previous_receipt.replace(receipt);
        if let Some(previous) = previous_seen {
            let gap = receipt
                .checked_sub(previous)
                .ok_or(AdapterError::CountOverflow)?;
            if gap <= 0 || gap > MAX_FRAME_GAP_NS {
                out.counts.receipt_gap_groups_refused =
                    out.counts.receipt_gap_groups_refused.saturating_add(1);
                out.counts.receipt_gap_events_refused =
                    out.counts.receipt_gap_events_refused.saturating_add(
                        u64::try_from(group_len).map_err(|_| AdapterError::CountOverflow)?,
                    );
                account_provenance_range(
                    quarantine_queue,
                    &mut out.quarantine,
                    &out.provenance,
                    start..end,
                    REASON_INPUT_INVALID,
                    clock_origin,
                )?;
                start = end;
                continue;
            }
        }
        if end > event_len || write > start {
            return Err(AdapterError::UnsupportedEvent);
        }
        out.events.copy_within(start..end, write);
        out.provenance.copy_within(start..end, write);
        write = write
            .checked_add(group_len)
            .ok_or(AdapterError::CountOverflow)?;
        start = end;
    }
    out.events.truncate(write);
    out.provenance.truncate(write);
    out.counts.events_emitted =
        u64::try_from(out.events.len()).map_err(|_| AdapterError::CountOverflow)?;
    account_final_events(
        quarantine_queue,
        &mut out.quarantine,
        &out.provenance,
        clock_origin,
    )?;
    Ok(())
}

fn fixed_mmps(mps: f32) -> Option<i32> {
    if !mps.is_finite() {
        return None;
    }
    let rounded = oa_ieee::round(f64::from(mps) * 1_000.0);
    if rounded < f64::from(i32::MIN) || rounded > f64::from(i32::MAX) {
        return None;
    }
    Some(rounded as i32)
}

// Keep source-specific state and accounting explicit at this narrow adapter boundary.
#[allow(clippy::too_many_arguments)]
fn adapt_sfdps_frame(
    frame: &RecordedFrame,
    issue_receipt_ns: i64,
    max_events: usize,
    next_sequence: &mut u64,
    parser: &mut Parser,
    decoder: &mut Decoder,
    quarantine_queue: &mut QuarantineQueue,
    quarantine: &mut Vec<RecordedQuarantine>,
    conversion_started: Instant,
    frame_started: Instant,
    out: &mut RecordedAdaptation,
) -> Result<(), AdapterError> {
    let already_decoded =
        usize::try_from(out.counts.sfdps_rows_decoded).map_err(|_| AdapterError::WorkBudget)?;
    let remaining_rows = MAX_SFDPS_ROWS_PER_ADAPTATION.saturating_sub(already_decoded);
    if remaining_rows == 0 {
        out.counts.sfdps_frames_over_capacity =
            out.counts.sfdps_frames_over_capacity.saturating_add(1);
        out.counts.unprocessed_frames = out.counts.unprocessed_frames.saturating_add(1);
        quarantine_item(
            quarantine_queue,
            quarantine,
            frame,
            QUARANTINE_FRAME_ROW_LOCATOR,
            REASON_RESOURCE_LIMIT,
            frame.payload.len() as u32,
            oa_feed::MAX_PAYLOAD as u32,
            conversion_started,
            frame_started,
        )?;
        return Ok(());
    }
    let doc = match parser.parse(&frame.payload) {
        Ok(doc) => doc,
        Err(_) => {
            out.counts.sfdps_payload_refused = out.counts.sfdps_payload_refused.saturating_add(1);
            quarantine_item(
                quarantine_queue,
                quarantine,
                frame,
                QUARANTINE_FRAME_ROW_LOCATOR,
                REASON_INPUT_INVALID,
                frame.payload.len() as u32,
                oa_feed::MAX_PAYLOAD as u32,
                conversion_started,
                frame_started,
            )?;
            return Ok(());
        }
    };
    if has_submillisecond_flight_timestamp(&doc, &frame.payload) {
        out.counts.sfdps_timestamp_precision_refused = out
            .counts
            .sfdps_timestamp_precision_refused
            .saturating_add(1);
        out.counts.sfdps_rows_refused = out.counts.sfdps_rows_refused.saturating_add(1);
        quarantine_item(
            quarantine_queue,
            quarantine,
            frame,
            QUARANTINE_FRAME_ROW_LOCATOR,
            REASON_INPUT_INVALID,
            frame.payload.len() as u32,
            oa_feed::MAX_PAYLOAD as u32,
            conversion_started,
            frame_started,
        )?;
        return Ok(());
    }
    let mut events = new_events(remaining_rows.min(4096), 1 << 20);
    let before = decoder.stats();
    let before_rejected = before.rejected;
    let before_field_errors = before.field_errors;
    let (before_unknown_elements, before_unknown_attributes, before_unknown_overflow) = (
        before.unknown_elements,
        before.unknown_attributes,
        before.unknown_overflow,
    );
    let summary = match decoder.decode_prefix(&doc, &frame.payload, &mut events) {
        Ok(summary) => summary,
        Err(_) => {
            out.counts.sfdps_payload_refused = out.counts.sfdps_payload_refused.saturating_add(1);
            quarantine_item(
                quarantine_queue,
                quarantine,
                frame,
                QUARANTINE_FRAME_ROW_LOCATOR,
                REASON_INPUT_INVALID,
                frame.payload.len() as u32,
                oa_feed::MAX_PAYLOAD as u32,
                conversion_started,
                frame_started,
            )?;
            return Ok(());
        }
    };
    out.counts.sfdps_not_decoded = out
        .counts
        .sfdps_not_decoded
        .saturating_add(u64::from(summary.not_decoded));
    out.counts.sfdps_rows_not_decoded_capacity = out
        .counts
        .sfdps_rows_not_decoded_capacity
        .saturating_add(u64::from(summary.not_decoded));
    if summary.not_decoded > 0 {
        quarantine_item(
            quarantine_queue,
            quarantine,
            frame,
            QUARANTINE_FRAME_ROW_LOCATOR,
            REASON_RESOURCE_LIMIT,
            summary.not_decoded,
            u32::try_from(remaining_rows).unwrap_or(u32::MAX),
            conversion_started,
            frame_started,
        )?;
    }
    out.counts.sfdps_sealed_messages = out
        .counts
        .sfdps_sealed_messages
        .saturating_add(u64::from(summary.sealed_window_dropped));
    let stats = decoder.stats();
    out.counts.sfdps_rejected_messages = out.counts.sfdps_rejected_messages.saturating_add(
        stats
            .rejected
            .iter()
            .zip(before_rejected)
            .map(|(a, b)| a.saturating_sub(b))
            .sum::<u64>(),
    );
    out.counts.sfdps_field_errors = out.counts.sfdps_field_errors.saturating_add(
        stats
            .field_errors
            .iter()
            .zip(before_field_errors)
            .map(|(a, b)| a.saturating_sub(b))
            .sum::<u64>(),
    );
    out.counts.sfdps_unknown_elements = out.counts.sfdps_unknown_elements.saturating_add(
        stats
            .unknown_elements
            .saturating_sub(before_unknown_elements),
    );
    out.counts.sfdps_unknown_attributes = out.counts.sfdps_unknown_attributes.saturating_add(
        stats
            .unknown_attributes
            .saturating_sub(before_unknown_attributes),
    );
    out.counts.sfdps_unknown_overflow = out.counts.sfdps_unknown_overflow.saturating_add(
        stats
            .unknown_overflow
            .saturating_sub(before_unknown_overflow),
    );
    out.counts.sfdps_rows_decoded = out
        .counts
        .sfdps_rows_decoded
        .saturating_add(u64::try_from(events.len).map_err(|_| AdapterError::CountOverflow)?);
    let seen_ms = issue_receipt_ns / 1_000_000;
    for row in 0..events.len {
        if oa_fixm::has_field(&events, row, Field::AircraftAddress)
            && events.address.get(row).is_some_and(|address| *address > 0)
        {
            out.counts.sfdps_rows_positive_address =
                out.counts.sfdps_rows_positive_address.saturating_add(1);
        }
        if oa_fixm::has_field(&events, row, Field::Callsign)
            && events
                .callsign
                .get(row)
                .is_some_and(|callsign| *callsign != [0; 8])
        {
            out.counts.sfdps_rows_nonempty_callsign =
                out.counts.sfdps_rows_nonempty_callsign.saturating_add(1);
        }
        let has_position = oa_fixm::has_field(&events, row, Field::Position);
        if has_position {
            out.counts.sfdps_positions_unmapped =
                out.counts.sfdps_positions_unmapped.saturating_add(1);
        }
        let mut adapter_stats = SfdpsAdapterStats::default();
        let mut ops = Vec::new();
        ops.try_reserve_exact(MAX_OPS_PER_MESSAGE)
            .map_err(|_| AdapterError::AllocationRefused)?;
        row_ops_with_doubt(
            &events,
            row,
            seen_ms,
            frame.sequence,
            &mut adapter_stats,
            &mut ops,
        );
        for op in &ops {
            if let Some(count) = out
                .counts
                .sfdps_emitted_operations
                .get_mut(usize::from(op.kind))
            {
                *count = count.saturating_add(1);
            }
        }
        out.counts.sfdps_owner_unknown = out
            .counts
            .sfdps_owner_unknown
            .saturating_add(adapter_stats.owner_unknown);
        out.counts.sfdps_handoff_incomplete = out
            .counts
            .sfdps_handoff_incomplete
            .saturating_add(adapter_stats.handoff_incomplete);
        out.counts.sfdps_handoff_unknown_unit = out
            .counts
            .sfdps_handoff_unknown_unit
            .saturating_add(adapter_stats.handoff_unknown_unit);
        out.counts.sfdps_handoff_receiving_only = out
            .counts
            .sfdps_handoff_receiving_only
            .saturating_add(adapter_stats.handoff_receiving_only);
        out.counts.sfdps_departure_not_active = out
            .counts
            .sfdps_departure_not_active
            .saturating_add(adapter_stats.departure_not_active);
        let unusable = adapter_stats
            .no_status
            .saturating_add(adapter_stats.owner_unknown)
            .saturating_add(adapter_stats.handoff_incomplete)
            .saturating_add(adapter_stats.handoff_unknown_unit)
            .saturating_add(adapter_stats.handoff_receiving_only)
            .saturating_add(adapter_stats.departure_not_active);
        out.counts.sfdps_operations_unusable = out
            .counts
            .sfdps_operations_unusable
            .saturating_add(unusable);
        out.counts.sfdps_no_status = out
            .counts
            .sfdps_no_status
            .saturating_add(adapter_stats.no_status);
        if ops.is_empty() {
            out.counts.sfdps_rows_no_operations =
                out.counts.sfdps_rows_no_operations.saturating_add(1);
            quarantine_item(
                quarantine_queue,
                quarantine,
                frame,
                u32::try_from(row)
                    .ok()
                    .and_then(|value| value.checked_add(1))
                    .ok_or(AdapterError::WorkBudget)?,
                REASON_INPUT_INVALID,
                1,
                MAX_OPS_PER_MESSAGE as u32,
                conversion_started,
                frame_started,
            )?;
            continue;
        }
        if out
            .events
            .len()
            .checked_add(ops.len())
            .is_none_or(|wanted| wanted > max_events)
        {
            out.counts.output_capacity_refusals =
                out.counts.output_capacity_refusals.saturating_add(1);
            out.counts.sfdps_rows_refused = out.counts.sfdps_rows_refused.saturating_add(1);
            quarantine_item(
                quarantine_queue,
                quarantine,
                frame,
                u32::try_from(row)
                    .ok()
                    .and_then(|value| value.checked_add(1))
                    .ok_or(AdapterError::WorkBudget)?,
                REASON_RESOURCE_LIMIT,
                u32::try_from(ops.len()).map_err(|_| AdapterError::WorkBudget)?,
                MAX_OPS_PER_MESSAGE as u32,
                conversion_started,
                frame_started,
            )?;
            continue;
        }
        let mut pending = Vec::new();
        pending
            .try_reserve_exact(ops.len())
            .map_err(|_| AdapterError::AllocationRefused)?;
        let mut unsupported = false;
        let mut row_after_receipt = false;
        let mut refusal_reasons = 0u16;
        for (operation_index, op) in ops.iter().enumerate() {
            match normalized_flight_operation(NormalizedFlightOperationInput {
                kind: op.kind,
                alt: op.alt,
                plan_id: op.plan_id,
                state: op.state,
                unit_a: op.unit_a,
                unit_b: op.unit_b,
                address: op.address,
                callsign: op.callsign,
                dep: op.dep,
                arr: op.arr,
                doubt: op.doubt,
            }) {
                Some((operation, address)) => {
                    let Some(source_ns) = op.ts_ms.checked_mul(1_000_000) else {
                        out.counts.invalid_operation_time =
                            out.counts.invalid_operation_time.saturating_add(1);
                        unsupported = true;
                        refusal_reasons |= REASON_INPUT_INVALID;
                        continue;
                    };
                    if source_ns < 0 {
                        out.counts.invalid_operation_time =
                            out.counts.invalid_operation_time.saturating_add(1);
                        unsupported = true;
                        refusal_reasons |= REASON_INPUT_INVALID;
                        continue;
                    }
                    if source_ns > frame.receipt_ns {
                        row_after_receipt = true;
                        unsupported = true;
                        refusal_reasons |= REASON_INPUT_INVALID;
                        continue;
                    }
                    if op.key.gufi == 0 {
                        out.counts.invalid_operation_identity =
                            out.counts.invalid_operation_identity.saturating_add(1);
                        unsupported = true;
                        refusal_reasons |= REASON_IDENTITY_OR_LOCATION_CONFLICT;
                        continue;
                    }
                    if !crate::input::is_valid_centre_code(&op.centre) {
                        out.counts.invalid_operation_centre =
                            out.counts.invalid_operation_centre.saturating_add(1);
                        unsupported = true;
                        refusal_reasons |= REASON_IDENTITY_OR_LOCATION_CONFLICT;
                        continue;
                    }
                    if op.kind == OP_ADDRESS && (address == 0 || address > 0x01ff_ffff) {
                        out.counts.invalid_operation_address =
                            out.counts.invalid_operation_address.saturating_add(1);
                        unsupported = true;
                        refusal_reasons |= REASON_IDENTITY_OR_LOCATION_CONFLICT;
                        continue;
                    }
                    pending.push((
                        NormalizedEvent {
                            receipt_ns: issue_receipt_ns,
                            input_receipt_ns: frame.receipt_ns,
                            source_ns,
                            sequence: 0,
                            source_message_id: None,
                            source: SourceKind::Flight,
                            identity: Identity {
                                flight_gufi: op.key.gufi,
                                aircraft_address: address,
                            },
                            centre: op.centre,
                            kind: EventKind::Flight(operation),
                        },
                        operation_index,
                    ));
                }
                None => {
                    if let Some(count) = out
                        .counts
                        .unsupported_operations
                        .get_mut(usize::from(op.kind))
                    {
                        *count = count.saturating_add(1);
                    }
                    unsupported = true;
                    refusal_reasons |= REASON_ALTITUDE_ROUTE_INVALID;
                }
            }
        }
        if row_after_receipt {
            // The row is refused whole, once, however many of its operations are stamped late.
            out.counts.source_after_receipt = out.counts.source_after_receipt.saturating_add(1);
            out.counts.sfdps_source_after_receipt =
                out.counts.sfdps_source_after_receipt.saturating_add(1);
        }
        if unsupported {
            out.counts.sfdps_rows_refused = out.counts.sfdps_rows_refused.saturating_add(1);
            quarantine_item(
                quarantine_queue,
                quarantine,
                frame,
                u32::try_from(row)
                    .ok()
                    .and_then(|value| value.checked_add(1))
                    .ok_or(AdapterError::WorkBudget)?,
                if refusal_reasons == 0 {
                    REASON_INPUT_INVALID
                } else {
                    refusal_reasons
                },
                u32::try_from(ops.len()).map_err(|_| AdapterError::WorkBudget)?,
                MAX_OPS_PER_MESSAGE as u32,
                conversion_started,
                frame_started,
            )?;
            continue;
        }
        let pending_count =
            u64::try_from(pending.len()).map_err(|_| AdapterError::CountOverflow)?;
        let sequence_end = next_sequence
            .checked_add(pending_count)
            .ok_or(AdapterError::CountOverflow)?;
        out.events
            .try_reserve(pending.len())
            .map_err(|_| AdapterError::AllocationRefused)?;
        out.provenance
            .try_reserve(pending.len())
            .map_err(|_| AdapterError::AllocationRefused)?;
        // `next_sequence` is the collision-free, cross-stream row identity allocated from the
        // shared flight sequence cursor. All operations in this decoded source row share it;
        // provenance retains the original stream/frame/row tuple independently.
        let source_message_id = *next_sequence;
        for (offset, (mut event, operation_index)) in pending.into_iter().enumerate() {
            if event.identity.aircraft_address == 0 {
                out.counts.unbound_flight_updates =
                    out.counts.unbound_flight_updates.saturating_add(1);
            }
            event.sequence = next_sequence
                .checked_add(u64::try_from(offset).map_err(|_| AdapterError::CountOverflow)?)
                .ok_or(AdapterError::CountOverflow)?;
            event.source_message_id = Some(source_message_id);
            out.events.push(event);
            out.provenance.push(EventProvenance {
                source: frame.source,
                stream_index: frame.stream_index,
                frame_sequence: frame.sequence,
                input_receipt_ns: frame.receipt_ns,
                jms_timestamp_ms: frame.jms_timestamp_ms,
                mono_ns: frame.mono_ns,
                oaf_flags: frame.oaf_flags,
                frame_byte_offset: frame.byte_offset,
                skipped_before: frame.skipped_before,
                emitted_item_ordinal: u32::try_from(
                    row.saturating_mul(MAX_OPS_PER_MESSAGE)
                        .saturating_add(operation_index),
                )
                .map_err(|_| AdapterError::CountOverflow)?,
                native_flags: events.flags.get(row).copied().unwrap_or(0),
                native_source: events.source.get(row).copied().unwrap_or([0; 2]),
            });
        }
        *next_sequence = sequence_end;
    }
    Ok(())
}

// A7.2: cold normalized operation arguments, mirroring one decoded source operation.
#[derive(Clone, Copy)]
struct NormalizedFlightOperationInput {
    kind: u8,
    alt: Alt,
    plan_id: [u8; 12],
    state: u8,
    unit_a: [u8; 8],
    unit_b: [u8; 8],
    address: u32,
    callsign: [u8; 8],
    dep: [u8; 12],
    arr: [u8; 12],
    doubt: u8,
}

fn normalized_flight_operation(
    input: NormalizedFlightOperationInput,
) -> Option<(crate::input::FlightOperation, u32)> {
    use crate::input::{FlightOperation, HandoffOperation};
    let NormalizedFlightOperationInput {
        kind,
        alt,
        plan_id,
        state,
        unit_a,
        unit_b,
        address,
        callsign,
        dep,
        arr,
        doubt,
    } = input;
    let op = match kind {
        OP_SET_PLAN if valid_padded_code(&plan_id) => FlightOperation::SetPlan {
            plan_id,
            status: state,
        },
        OP_DEPART => FlightOperation::Depart,
        OP_COMPLETE => FlightOperation::Complete,
        OP_CANCEL => FlightOperation::Cancel,
        OP_DROP => FlightOperation::Drop,
        OP_ASSIGN if alt.form == ALT_SIMPLE => FlightOperation::AssignAltitude {
            altitude_ft: alt.a_ft,
        },
        OP_ASSIGN if alt.form == ALT_NIL => FlightOperation::ClearAssignedAltitude,
        OP_INTERIM if alt.form == ALT_SIMPLE => FlightOperation::SetInterimAltitude {
            altitude_ft: Some(alt.a_ft),
        },
        OP_INTERIM if alt.form == ALT_NIL => {
            FlightOperation::SetInterimAltitude { altitude_ft: None }
        }
        OP_OWNER if valid_padded_unit_parts(&unit_a) => {
            let (unit_code, sector_code) = split_unit_parts(&unit_a)?;
            FlightOperation::SetOwnerParts {
                unit_code,
                sector_code,
            }
        }
        OP_ADDRESS => FlightOperation::SetAddress,
        OP_DOUBT if doubt != 0 && doubt & !DOUBT_ALL == 0 => {
            FlightOperation::SetDoubt { mask: doubt }
        }
        OP_IDENTITY
            if (callsign != [0; 8] || dep != [0; 12] || arr != [0; 12])
                && valid_optional_padded_ascii(&callsign)
                && valid_optional_padded_ascii(&dep)
                && valid_optional_padded_ascii(&arr) =>
        {
            FlightOperation::SetIdentity {
                callsign,
                departure: dep,
                arrival: arr,
            }
        }
        OP_HO_ACCEPT if valid_padded_ascii(&unit_b) => FlightOperation::Handoff {
            operation: HandoffOperation::Accept,
            unit: unit_b,
        },
        OP_HO_TAKE if valid_padded_ascii(&unit_b) => FlightOperation::Handoff {
            operation: HandoffOperation::Take,
            unit: unit_b,
        },
        // These source lifecycle events remain unsupported because this representation cannot
        // preserve their remaining event-specific fields.
        OP_HO_INITIATE | OP_HO_UPDATE | OP_HO_RETRACT | OP_HO_FAIL | OP_REQUEST => return None,
        _ => return None,
    };
    Some((op, if kind == OP_ADDRESS { address } else { 0 }))
}

fn valid_optional_padded_ascii(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| *byte == 0) || valid_padded_ascii(bytes)
}

fn valid_padded_ascii(bytes: &[u8]) -> bool {
    if !bytes.is_ascii() {
        return false;
    }
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    end > 0
        && bytes
            .get(end..)
            .is_some_and(|tail| tail.iter().all(|&b| b == 0))
}

fn valid_padded_code(bytes: &[u8]) -> bool {
    valid_padded_ascii(bytes)
        && bytes
            .iter()
            .take_while(|&&byte| byte != 0)
            .all(u8::is_ascii_alphanumeric)
}

fn valid_padded_unit_code(bytes: &[u8; 4]) -> bool {
    let mut saw_padding = false;
    let mut saw_code = false;
    for byte in bytes {
        if *byte == 0 {
            saw_padding = true;
        } else if saw_padding || !(byte.is_ascii_alphanumeric() || *byte == b'?') {
            return false;
        } else {
            saw_code = true;
        }
    }
    saw_code
}

fn split_unit_parts(bytes: &[u8; 8]) -> Option<([u8; 4], [u8; 4])> {
    let unit_code = bytes
        .get(..4)
        .and_then(|part| <[u8; 4]>::try_from(part).ok())?;
    let sector_code = bytes
        .get(4..)
        .and_then(|part| <[u8; 4]>::try_from(part).ok())?;
    Some((unit_code, sector_code))
}

fn valid_padded_unit_parts(bytes: &[u8; 8]) -> bool {
    let Some((unit_code, sector_code)) = split_unit_parts(bytes) else {
        return false;
    };
    valid_padded_unit_code(&unit_code) && (sector_code == [0; 4] || valid_padded_code(&sector_code))
}

/// Converts a bounded prefix of decoded ADS-B positions. Oversize input emits no prefix: the
/// whole recording batch is refused and `over_capacity` records its size. Missing GUFI is emitted
/// as explicit zero for raw positions; ambiguous identity is refused. GUFI is never inferred.
pub fn adapt_positions(
    rows: &[RecordedPosition],
    capacity: usize,
) -> Result<AdapterOutput, AdapterError> {
    if capacity == 0 {
        return Err(AdapterError::ZeroCapacity);
    }
    let mut counts = AdapterCounts {
        examined: u64::try_from(rows.len()).map_err(|_| AdapterError::CountOverflow)?,
        ..AdapterCounts::default()
    };
    let mut events = Vec::with_capacity(rows.len().min(capacity));
    if rows.len() > capacity {
        counts.over_capacity =
            u64::try_from(rows.len() - capacity).map_err(|_| AdapterError::CountOverflow)?;
        return Ok(AdapterOutput { events, counts });
    }
    for row in rows {
        let gufi = match row.identity {
            RecordedIdentity::Unknown => {
                counts.unknown_identity += 1;
                0
            }
            RecordedIdentity::Ambiguous => {
                counts.ambiguous_identity += 1;
                continue;
            }
            RecordedIdentity::Unique { gufi: 0 } => {
                counts.invalid_record += 1;
                continue;
            }
            RecordedIdentity::Unique { gufi } => gufi,
        };
        if row.receipt_ns < 0 || row.source_ns < 0 || row.source_ns > row.receipt_ns {
            counts.invalid_record += 1;
            counts.invalid_time += 1;
            continue;
        }
        if oa_sealed::in_sealed_window(row.receipt_ns) || oa_sealed::in_sealed_window(row.source_ns)
        {
            counts.invalid_record += 1;
            counts.sealed_time += 1;
            continue;
        }
        if row.address == 0 || row.address > 0x01ff_ffff {
            counts.invalid_record += 1;
            counts.invalid_address += 1;
            continue;
        }
        if !(-900_000_000..=900_000_000).contains(&row.latitude_e7)
            || !(-1_800_000_000..=1_800_000_000).contains(&row.longitude_e7)
        {
            counts.invalid_record += 1;
            counts.invalid_coordinate += 1;
            continue;
        }
        // An altitude outside the bounds keeps the row: no altitude and no vertical rate, counted.
        let (altitude_ft, vertical_rate_fpm) = match row.altitude_ft {
            Some(v) if !usable_adsb_altitude(v) => {
                counts.invalid_altitude += 1;
                (None, None)
            }
            _ => (row.altitude_ft, row.vertical_rate_fpm),
        };
        if !crate::input::is_valid_centre_code(&row.centre) {
            counts.invalid_record += 1;
            counts.invalid_centre += 1;
            continue;
        }
        events.push(NormalizedEvent {
            receipt_ns: row.receipt_ns,
            input_receipt_ns: row.receipt_ns,
            source_ns: row.source_ns,
            sequence: row.sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: gufi,
                aircraft_address: row.address,
            },
            centre: row.centre,
            kind: EventKind::Position {
                latitude_e7: row.latitude_e7,
                longitude_e7: row.longitude_e7,
                altitude_ft,
                east_mmps: row.east_mmps,
                north_mmps: row.north_mmps,
                vertical_rate_fpm,
                track_callsign: None,
                accuracy: row.accuracy,
                squawk: row.squawk,
            },
        });
        counts.emitted += 1;
    }
    Ok(AdapterOutput { events, counts })
}

/// Serializes supported output rows using the existing normalized protocol's position grammar.
/// The caller must supply complete output; refusal accounting remains with `AdapterOutput`.
pub fn serialize_positions(events: &[NormalizedEvent]) -> Result<String, AdapterError> {
    let mut out = String::from("OA-RS\t1\n");
    for event in events {
        let EventKind::Position { .. } = event.kind else {
            return Err(AdapterError::UnsupportedEvent);
        };
        if event.source != SourceKind::Surveillance {
            return Err(AdapterError::UnsupportedEvent);
        }
        if !crate::input::is_valid_centre_code(&event.centre) {
            return Err(AdapterError::InvalidCentre);
        }
        use core::fmt::Write;
        write!(
            out,
            "v1\t{}\t{}\t{}\tSURVEILLANCE\t{:032X}\t{:06X}\t{}\tPOS",
            event.receipt_ns,
            event.source_ns,
            event.sequence,
            event.identity.flight_gufi,
            event.identity.aircraft_address,
            ascii_trimmed(&event.centre)?
        )
        .map_err(|_| AdapterError::CountOverflow)?;
        append_position_payload(&mut out, event)?;
        out.push('\n');
    }
    Ok(out)
}

fn append_position_payload(out: &mut String, event: &NormalizedEvent) -> Result<(), AdapterError> {
    use core::fmt::Write;
    let EventKind::Position {
        latitude_e7,
        longitude_e7,
        altitude_ft,
        east_mmps,
        north_mmps,
        vertical_rate_fpm,
        track_callsign,
        accuracy,
        squawk,
    } = event.kind
    else {
        return Err(AdapterError::UnsupportedEvent);
    };
    if event.source != SourceKind::Surveillance || !accuracy.is_valid() {
        return Err(AdapterError::UnsupportedEvent);
    }
    write!(
        out,
        "\t{}\t{}\t{}\t{}\t{}\t{}",
        latitude_e7,
        longitude_e7,
        altitude_ft.map_or_else(|| "-".to_owned(), |v| v.to_string()),
        east_mmps,
        north_mmps,
        vertical_rate_fpm.map_or_else(|| "-".to_owned(), |v| v.to_string())
    )
    .map_err(|_| AdapterError::CountOverflow)?;
    if let Some(callsign) = track_callsign {
        if normalized_adsb_callsign(callsign) != Some(callsign) {
            return Err(AdapterError::InvalidField);
        }
        write!(out, "\tCALLSIGN\t{}", ascii_trimmed(&callsign)?)
            .map_err(|_| AdapterError::CountOverflow)?;
    }
    write!(
        out,
        "\tACCURACY\t{}\t{}\t{}\t{}",
        accuracy.pos_sigma_mm,
        if accuracy.has_velocity {
            accuracy.vel_sigma_mmps.to_string()
        } else {
            "-".to_owned()
        },
        accuracy.vel_lag_ms,
        if accuracy.low_quality { "LOW" } else { "OK" }
    )
    .map_err(|_| AdapterError::CountOverflow)?;
    if let Some(code) = squawk {
        let digits = crate::input::squawk_octal_text(code).ok_or(AdapterError::InvalidField)?;
        write!(out, "\tSQUAWK\t{digits}").map_err(|_| AdapterError::CountOverflow)?;
    }
    Ok(())
}

/// Serializes the complete subset emitted by the recording adapter as the established OA-RS v1
/// protocol. A row that cannot be represented within 768 bytes refuses the serialization whole.
pub fn serialize_recorded_events(events: &[NormalizedEvent]) -> Result<String, AdapterError> {
    let mut out = String::from("OA-RS\t1\n");
    for event in events {
        append_recorded_event_row(&mut out, event)?;
    }
    Ok(out)
}

fn serialize_recorded_event_row(event: &NormalizedEvent) -> Result<String, AdapterError> {
    use crate::input::MAX_EVENT_LINE_BYTES;
    use core::fmt::Write;
    let (source_name, kind) = match (event.source, event.kind) {
        (SourceKind::Surveillance, EventKind::Position { .. }) => ("SURVEILLANCE", "POS"),
        (SourceKind::Surveillance, EventKind::Ground) => ("SURVEILLANCE", "GROUND"),
        (SourceKind::Surveillance, EventKind::GroundUnknown) => ("SURVEILLANCE", "GROUND_UNKNOWN"),
        (SourceKind::Flight, EventKind::Flight(_)) => ("FLIGHT", "FLIGHT"),
        (SourceKind::Surveillance, EventKind::FeedState { .. }) => ("SURVEILLANCE", "FEED"),
        (SourceKind::Flight, EventKind::FeedState { .. }) => ("FLIGHT", "FEED"),
        _ => return Err(AdapterError::UnsupportedEvent),
    };
    if !crate::input::is_valid_centre_code(&event.centre)
        || event.identity.aircraft_address > 0x01ff_ffff
    {
        return Err(AdapterError::InvalidCentre);
    }
    if event.input_receipt_ns < 0
        || event.input_receipt_ns > event.receipt_ns
        || event.source_ns > event.input_receipt_ns
    {
        return Err(AdapterError::InvalidField);
    }
    let mut row = String::new();
    write!(
        row,
        "v1\t{}\t{}\t{}\t{}\t{:032X}\t{:06X}\t{}\t{}",
        event.receipt_ns,
        event.source_ns,
        event.sequence,
        source_name,
        event.identity.flight_gufi,
        event.identity.aircraft_address,
        ascii_trimmed(&event.centre)?,
        kind
    )
    .map_err(|_| AdapterError::CountOverflow)?;
    append_recorded_event_payload(&mut row, event)?;
    if event.input_receipt_ns != event.receipt_ns {
        write!(row, "\tRAWRECEIPT\t{}", event.input_receipt_ns)
            .map_err(|_| AdapterError::CountOverflow)?;
    }
    if let Some(source_message_id) = event.source_message_id {
        if event.source != SourceKind::Flight {
            return Err(AdapterError::UnsupportedEvent);
        }
        write!(row, "\tSRCMSG\t{source_message_id}").map_err(|_| AdapterError::CountOverflow)?;
    }
    if row.len() > MAX_EVENT_LINE_BYTES {
        return Err(AdapterError::RowTooLong);
    }
    row.push('\n');
    Ok(row)
}

fn append_recorded_event_payload(
    out: &mut String,
    event: &NormalizedEvent,
) -> Result<(), AdapterError> {
    use crate::input::{FlightOperation, HandoffOperation};
    use core::fmt::Write;
    match event.kind {
        EventKind::Position { .. } => {
            if event.source != SourceKind::Surveillance {
                return Err(AdapterError::UnsupportedEvent);
            }
            append_position_payload(out, event)?;
        }
        EventKind::Ground => {
            if event.source != SourceKind::Surveillance
                || event.identity.flight_gufi != 0
                || event.identity.aircraft_address == 0
                || event.identity.aircraft_address > oa_track::MAX_AIRCRAFT_ADDRESS
            {
                return Err(AdapterError::InvalidField);
            }
        }
        EventKind::GroundUnknown => {
            if event.source != SourceKind::Surveillance
                || event.identity.flight_gufi != 0
                || event.identity.aircraft_address == 0
                || event.identity.aircraft_address > oa_track::MAX_AIRCRAFT_ADDRESS
            {
                return Err(AdapterError::InvalidField);
            }
        }
        EventKind::FeedState { available, reason }
            if matches!(event.source, SourceKind::Surveillance | SourceKind::Flight)
                && event.identity.flight_gufi == 0
                && event.identity.aircraft_address == 0 =>
        {
            write!(out, "\t{}\t{reason}", if available { "UP" } else { "DOWN" })
                .map_err(|_| AdapterError::CountOverflow)?;
        }
        EventKind::Flight(op) if event.source == SourceKind::Flight => {
            match op {
                FlightOperation::SetPlanByKey { .. }
                | FlightOperation::CancelPlanByKey { .. }
                | FlightOperation::SetOwnerByKey { .. } => {
                    return Err(AdapterError::UnsupportedEvent);
                }
                FlightOperation::SetPlan { plan_id, status } => {
                    if !valid_padded_code(&plan_id) {
                        return Err(AdapterError::InvalidField);
                    }
                    write!(out, "\tPLAN\t{}\t{}", ascii_trimmed(&plan_id)?, status)
                }
                FlightOperation::Depart => write!(out, "\tDEPART"),
                FlightOperation::Complete => write!(out, "\tCOMPLETE"),
                FlightOperation::Cancel => write!(out, "\tCANCEL"),
                FlightOperation::Drop => write!(out, "\tDROP"),
                FlightOperation::AssignAltitude { altitude_ft } => {
                    write!(out, "\tASSIGNED\t{altitude_ft}")
                }
                FlightOperation::ClearAssignedAltitude => write!(out, "\tUNASSIGNED"),
                FlightOperation::SetInterimAltitude { altitude_ft } => write!(
                    out,
                    "\tINTERIM\t{}",
                    altitude_ft.map_or_else(|| "-".to_owned(), |v| v.to_string())
                ),
                FlightOperation::SetOwner { unit } => {
                    write!(out, "\tOWNER\t{}", ascii_trimmed(&unit)?)
                }
                FlightOperation::SetOwnerParts {
                    unit_code,
                    sector_code,
                } => {
                    if !valid_padded_unit_code(&unit_code)
                        || (sector_code != [0; 4] && !valid_padded_code(&sector_code))
                    {
                        return Err(AdapterError::InvalidField);
                    }
                    let sector = if sector_code == [0; 4] {
                        "-".to_owned()
                    } else {
                        ascii_trimmed(&sector_code)?
                    };
                    write!(
                        out,
                        "\tOWNER_PARTS\t{}\t{}",
                        ascii_trimmed(&unit_code)?,
                        sector
                    )
                }
                FlightOperation::SetAddress => write!(out, "\tADDRESS"),
                FlightOperation::SetDoubt { mask } => {
                    if mask == 0 || mask & !DOUBT_ALL != 0 {
                        return Err(AdapterError::InvalidField);
                    }
                    write!(out, "\tDOUBT\t{mask}")
                }
                FlightOperation::SetIdentity {
                    callsign,
                    departure,
                    arrival,
                } => {
                    if callsign == [0; 8] && departure == [0; 12] && arrival == [0; 12] {
                        return Err(AdapterError::InvalidField);
                    }
                    let operation =
                        if callsign == [0; 8] || departure == [0; 12] || arrival == [0; 12] {
                            "IDENTITY_PARTIAL"
                        } else {
                            "IDENTITY"
                        };
                    write!(
                        out,
                        "\t{operation}\t{}\t{}\t{}",
                        ascii_optional_trimmed(&callsign)?,
                        ascii_optional_trimmed(&departure)?,
                        ascii_optional_trimmed(&arrival)?
                    )
                }
                FlightOperation::Handoff { operation, unit } => {
                    let name = match operation {
                        HandoffOperation::Update => "HO_UPDATE",
                        HandoffOperation::Offer => "HO_OFFER",
                        HandoffOperation::Accept => "HO_ACCEPT",
                        HandoffOperation::Take => "HO_TAKE",
                        HandoffOperation::Retract => "HO_RETRACT",
                        HandoffOperation::Fail => "HO_FAIL",
                    };
                    write!(out, "\t{name}\t{}", ascii_trimmed(&unit)?)
                }
                FlightOperation::HandoffByKey { .. } => {
                    return Err(AdapterError::UnsupportedEvent);
                }
            }
            .map_err(|_| AdapterError::CountOverflow)?;
        }
        _ => return Err(AdapterError::UnsupportedEvent),
    }
    Ok(())
}

/// Append one established OA-RS event row without its file header. The caller must bound the
/// destination before appending; the serialized row itself retains the existing 768-byte cap.
pub(crate) fn append_recorded_event_row(
    out: &mut String,
    event: &NormalizedEvent,
) -> Result<(), AdapterError> {
    let row = serialize_recorded_event_row(event)?;
    out.try_reserve(row.len())
        .map_err(|_| AdapterError::AllocationRefused)?;
    out.push_str(&row);
    Ok(())
}

/// Deterministic companion manifest binding each normalized line to its input recording frame.
pub fn serialize_provenance(
    events: &[NormalizedEvent],
    provenance: &[EventProvenance],
    streams: &[crate::recordings_reader::RecordingStreamProvenance],
) -> Result<String, AdapterError> {
    use core::fmt::Write;
    if events.len() != provenance.len() {
        return Err(AdapterError::UnsupportedEvent);
    }
    let mut out = String::from("OA-RS-PROVENANCE\t1\n");
    for stream in streams {
        let feed = match stream.source {
            RecordingSource::Adsb => "ADSB",
            RecordingSource::Sfdps => "SFDPS",
        };
        let mut digest = [0u8; 64];
        oa_sha256::to_hex_into(&stream.sha256, &mut digest);
        let digest = core::str::from_utf8(&digest).map_err(|_| AdapterError::InvalidField)?;
        writeln!(
            out,
            "STREAM\t{}\t{}\t{}\t{}\t{}\t{}",
            stream.stream_index,
            feed,
            digest,
            stream.compressed_bytes,
            stream.decoded_bytes,
            u8::from(stream.gzip)
        )
        .map_err(|_| AdapterError::CountOverflow)?;
    }
    for (index, (event, origin)) in events.iter().zip(provenance).enumerate() {
        append_provenance_event_row(&mut out, index, event, *origin)?;
    }
    Ok(out)
}

/// Append one established provenance row without a file header or stream table.
pub(crate) fn append_provenance_event_row(
    out: &mut String,
    index: usize,
    event: &NormalizedEvent,
    origin: EventProvenance,
) -> Result<(), AdapterError> {
    use core::fmt::Write;
    let source = match event.source {
        SourceKind::Surveillance => "SURVEILLANCE",
        SourceKind::Flight => "FLIGHT",
        SourceKind::Route => "ROUTE",
        SourceKind::Weather => "WEATHER",
        SourceKind::Adaptation => "ADAPTATION",
    };
    let feed = match origin.source {
        RecordingSource::Adsb => "ADSB",
        RecordingSource::Sfdps => "SFDPS",
    };
    writeln!(
        out,
        "EVENT\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:02X}\t{}\t{}\t{:08X}\t{:02X}{:02X}",
        index,
        source,
        event.sequence,
        feed,
        origin.stream_index,
        origin.frame_sequence,
        origin.input_receipt_ns,
        origin.frame_byte_offset,
        origin.jms_timestamp_ms,
        origin
            .mono_ns
            .map_or_else(|| "-".to_owned(), |v| v.to_string()),
        origin.oaf_flags,
        origin.skipped_before,
        origin.emitted_item_ordinal,
        origin.native_flags,
        origin.native_source[0],
        origin.native_source[1]
    )
    .map_err(|_| AdapterError::CountOverflow)
}

/// Serializes refusal locators and reason metadata. Raw payloads are deliberately not copied;
/// operators use stream index, frame offset, and source row locator to retrieve the original item.
pub fn serialize_quarantine(records: &[RecordedQuarantine]) -> Result<String, AdapterError> {
    use core::fmt::Write;
    if records.len() > MAX_QUARANTINE_RECORDS {
        return Err(AdapterError::WorkBudget);
    }
    let reserve = records
        .len()
        .checked_mul(136)
        .and_then(|size| size.checked_add(64))
        .ok_or(AdapterError::CountOverflow)?;
    let mut out = String::new();
    out.try_reserve_exact(reserve)
        .map_err(|_| AdapterError::AllocationRefused)?;
    out.push_str("OA-REGIONAL-QUARANTINE\t1\n");
    for record in records {
        let source = match record.event.identity.source {
            InputSource::FlightData => "FLIGHT",
            InputSource::Surveillance => "SURVEILLANCE",
            InputSource::Adaptation => "ADAPTATION",
        };
        writeln!(
            out,
            "ITEM\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            source,
            record.stream_index,
            record.frame_sequence,
            record.frame_byte_offset,
            record.row_locator,
            record.event.identity.item_id,
            record.event.reasons.0,
            record.event.clock_domain_id,
            record.event.completed_at_ns,
            u8::from(record.manual_handling_required)
        )
        .map_err(|_| AdapterError::CountOverflow)?;
    }
    Ok(out)
}

fn ascii_optional_trimmed<const N: usize>(bytes: &[u8; N]) -> Result<String, AdapterError> {
    if bytes.iter().all(|byte| *byte == 0) {
        Ok("-".to_owned())
    } else {
        ascii_trimmed(bytes)
    }
}

fn normalized_adsb_callsign(source: [u8; 8]) -> Option<[u8; 8]> {
    if !source.is_ascii() {
        return None;
    }
    let end = source
        .iter()
        .position(|byte| *byte == b' ' || *byte == 0)
        .unwrap_or(source.len());
    let prefix = source.get(..end)?;
    if prefix.is_empty()
        || !prefix.iter().all(u8::is_ascii_alphanumeric)
        || source
            .get(end..)?
            .iter()
            .any(|byte| *byte != b' ' && *byte != 0)
    {
        return None;
    }
    let mut normalized = [0; 8];
    normalized.get_mut(..end)?.copy_from_slice(prefix);
    Some(normalized)
}

fn attach_adsb_callsign(mut event: NormalizedEvent, source: [u8; 8]) -> NormalizedEvent {
    if let EventKind::Position { track_callsign, .. } = &mut event.kind {
        *track_callsign = normalized_adsb_callsign(source);
    }
    event
}

fn ascii_trimmed(bytes: &[u8]) -> Result<String, AdapterError> {
    if !bytes.is_ascii() {
        return Err(AdapterError::InvalidField);
    }
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    if bytes
        .get(end..)
        .is_some_and(|tail| tail.iter().any(|&b| b != 0))
    {
        return Err(AdapterError::InvalidField);
    }
    core::str::from_utf8(bytes.get(..end).ok_or(AdapterError::InvalidField)?)
        .map(str::to_owned)
        .map_err(|_| AdapterError::InvalidField)
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::RecordedFrame;
    use crate::recordings_reader::RecordingSource;
    use oa_adsb::{encode_payload, reports_push, Reports};

    /// Valid ordinary ADS-B fields shared by unit-test row fixtures.
    pub(crate) fn valid_adsb_row(
        time_ns: i64,
        icao: u32,
        lat_e7: i32,
        lon_e7: i32,
    ) -> oa_adsb::Row {
        oa_adsb::Row {
            time_ns,
            icao,
            lat_e7,
            lon_e7,
            baro_alt_ft: 35_000,
            gs_dkt: 4_500,
            track_ddeg: 900,
            vrate_fpm: 0,
            nic: 8,
            nac_p: 9,
            nac_v: 2,
            sil: 3,
            version: 2,
            source: 0,
            ..oa_adsb::ROW_EMPTY
        }
    }

    /// Build one encoded-row fixture. Row vector order is the source ordinal order retained by
    /// the decoder; the frame metadata parameters remain explicit for cross-stream tests.
    pub(crate) fn adsb_frame(
        version: u8,
        stream_index: u8,
        sequence: u64,
        receipt_ns: i64,
        mono_ns: Option<u64>,
        byte_offset: u64,
        rows: &[oa_adsb::Row],
    ) -> Result<RecordedFrame, String> {
        match (version, mono_ns) {
            (1, None) | (2, Some(_)) => {}
            _ => return Err("synthetic ADS-B frame version/clock mismatch".into()),
        }
        if rows.is_empty() {
            return Err("synthetic ADS-B frame needs at least one row".into());
        }
        let mut reports = Reports::default();
        for row in rows {
            reports_push(&mut reports, row);
        }
        let mut payload = Vec::new();
        encode_payload(&mut payload, &reports, 0, rows.len())
            .map_err(|_| "synthetic ADS-B payload encode failed")?;
        Ok(RecordedFrame {
            source: RecordingSource::Adsb,
            stream_index,
            receipt_ns,
            sequence,
            jms_timestamp_ms: receipt_ns / 1_000_000,
            mono_ns,
            oaf_flags: oa_feed::FLAG_BYTES,
            byte_offset,
            skipped_before: 0,
            kind: oa_feed::Kind::Message,
            payload,
        })
    }

    /// Serialize a fixture using its OAF1/OAF2 clock fields without changing row order.
    pub(crate) fn encode_adsb_frame(frame: &RecordedFrame) -> Result<Vec<u8>, String> {
        let header_len = if frame.mono_ns.is_some() {
            oa_feed::HEADER_LEN_V2
        } else {
            oa_feed::HEADER_LEN
        };
        let mut bytes = vec![0u8; header_len + frame.payload.len() + oa_feed::TRAILER_LEN];
        let written = match frame.mono_ns {
            Some(mono_ns) => oa_feed::encode_frame_mono(
                &mut bytes,
                frame.kind as u8,
                frame.oaf_flags,
                frame.sequence,
                frame.receipt_ns,
                frame.jms_timestamp_ms,
                mono_ns,
                &frame.payload,
            ),
            None => oa_feed::encode_frame(
                &mut bytes,
                frame.kind as u8,
                frame.oaf_flags,
                frame.sequence,
                frame.receipt_ns,
                frame.jms_timestamp_ms,
                &frame.payload,
            ),
        }
        .ok_or_else(|| "synthetic OAF frame encode failed".to_owned())?;
        bytes.truncate(written);
        Ok(bytes)
    }

    pub(crate) struct RawGroundScenario {
        pub(crate) frames: Vec<crate::recordings_reader::RecordedFrame>,
        pub(crate) cutoffs: [i64; 7],
        pub(crate) addresses: Vec<u32>,
        pub(crate) ground_rows: usize,
        pub(crate) pair: [u32; 2],
        pub(crate) blocked_receipt: i64,
        pub(crate) ground_receipt: i64,
        pub(crate) clear_receipt: i64,
    }

    pub(crate) fn raw_ground_scenario(seed: u8) -> Result<RawGroundScenario, String> {
        let base = 1_800_000_000_000_000_000i64;
        let lag_ns = i64::from(seed + 1) * 10_000_000;
        let pair = [
            0x123450 + u32::from(seed) * 2,
            0x123451 + u32::from(seed) * 2,
        ];
        let stream = seed % 3;
        let version = if seed % 2 == 0 { 1 } else { 2 };
        let frame = |sequence: u64, receipt_ns: i64, rows: &[oa_adsb::Row]| {
            adsb_frame(
                version,
                stream,
                sequence,
                receipt_ns,
                (version == 2).then_some(sequence),
                sequence.saturating_mul(16_384),
                rows,
            )
        };
        let position_rows = |receipt_ns: i64| {
            let mut rows = pair.map(|address| {
                let mut row =
                    valid_adsb_row(receipt_ns - lag_ns, address, 410_000_000, -870_000_000);
                row.gs_dkt = 194;
                row
            });
            if seed % 2 != 0 {
                rows.reverse();
            }
            rows
        };
        let ground_receipt = base + 4 * crate::surveillance::SECOND_NS;
        let blocked_receipt = ground_receipt + crate::surveillance::SECOND_NS;
        let clear_receipt = blocked_receipt + crate::surveillance::SECOND_NS;
        let ground_addresses = (0..32u32)
            .map(|index| 0x200000 + (index * 17 + u32::from(seed)) % 32)
            .collect::<Vec<_>>();
        let mut addresses = ground_addresses.clone();
        addresses.extend(pair);
        let grounds = ground_addresses
            .iter()
            .copied()
            .map(|address| oa_adsb::Row {
                flags: oa_adsb::F_GROUND,
                baro_alt_ft: oa_adsb::NONE_I32,
                gs_dkt: 100,
                ..valid_adsb_row(base - lag_ns, address, 0, 0)
            })
            .collect::<Vec<_>>();
        let mut overfull = (0..crate::session::MAX_EVENTS_PER_RECEIPT)
            .map(|offset| {
                let address = 0x300000 + u32::try_from(offset).map_err(|_| "address overflow")?;
                addresses.push(address);
                Ok(valid_adsb_row(
                    blocked_receipt - lag_ns,
                    address,
                    410_000_000,
                    -870_000_000,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let position_a =
            valid_adsb_row(blocked_receipt - lag_ns, pair[0], 410_000_000, -870_000_000);
        if seed % 2 == 0 {
            overfull.insert(0, position_a);
        } else {
            overfull.push(position_a);
        }
        // A ground flag at 300 kt (3000 dkt) contradicts itself, so it is published as
        // GroundUnknown clearing evidence.
        let clear_a = oa_adsb::Row {
            flags: oa_adsb::F_GROUND,
            baro_alt_ft: oa_adsb::NONE_I32,
            gs_dkt: 3_000,
            ..valid_adsb_row(clear_receipt - lag_ns, pair[0], 410_000_000, -870_000_000)
        };
        let frames = vec![
            frame(1, base, &grounds)?,
            frame(
                2,
                base + crate::surveillance::SECOND_NS,
                &position_rows(base + crate::surveillance::SECOND_NS),
            )?,
            frame(
                3,
                base + 2 * crate::surveillance::SECOND_NS,
                &position_rows(base + 2 * crate::surveillance::SECOND_NS),
            )?,
            frame(
                4,
                base + 3 * crate::surveillance::SECOND_NS,
                &position_rows(base + 3 * crate::surveillance::SECOND_NS),
            )?,
            frame(
                5,
                ground_receipt,
                &[oa_adsb::Row {
                    flags: oa_adsb::F_GROUND,
                    baro_alt_ft: oa_adsb::NONE_I32,
                    gs_dkt: 100,
                    ..valid_adsb_row(ground_receipt - lag_ns, pair[0], 0, 0)
                }],
            )?,
            frame(6, blocked_receipt, &overfull)?,
            frame(
                7,
                clear_receipt,
                &[clear_a, position_rows(clear_receipt)[1]],
            )?,
        ];
        Ok(RawGroundScenario {
            frames,
            cutoffs: [
                base,
                base + crate::surveillance::SECOND_NS,
                base + 2 * crate::surveillance::SECOND_NS,
                base + 3 * crate::surveillance::SECOND_NS,
                ground_receipt,
                blocked_receipt,
                clear_receipt,
            ],
            addresses,
            ground_rows: ground_addresses.len(),
            pair,
            blocked_receipt,
            ground_receipt,
            clear_receipt,
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod tests {
    use super::*;
    use oa_adsb::{encode_payload, F_STALE};

    fn adapt_phase_fixture(frames: &[RecordedFrame]) -> RecordedAdaptation {
        let decoded_bytes = frames
            .iter()
            .map(|frame| u64::try_from(frame.payload.len()).expect("fixture byte count fits"))
            .sum();
        adapt_recorded_frames(
            frames,
            RecordingCounts {
                total_frames: u64::try_from(frames.len()).expect("fixture frame count fits"),
                total_decoded_bytes: decoded_bytes,
                ..RecordingCounts::default()
            },
            DEVELOPMENT_RECORDING_BUDGET.max_rows,
            *b"ZAU1",
        )
        .expect("bounded raw archive rows adapt")
    }

    fn replay_adapted_events(
        events: &[NormalizedEvent],
    ) -> (
        Vec<crate::runtime::RegionalFrame>,
        Vec<i64>,
        Vec<(i64, String)>,
    ) {
        let normalized = serialize_recorded_events(events).expect("normalized events serialize");
        let model = crate::cli::synthetic_model().expect("synthetic replay model");
        let snapshot = oa_airspace::core::snapshot::encode(&model).expect("snapshot encodes");
        let mut runtime = crate::runtime::regional_new(
            model,
            oa_sha256::sha256(&snapshot),
            *b"ZAU1",
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 180.0,
            },
        )
        .expect("runtime accepts synthetic replay model");
        let mut cursor = crate::session::session_cursor_new();
        let mut frames = Vec::new();
        let mut source_only_receipts = Vec::new();
        let mut refused_receipts = Vec::new();
        for line in normalized.split_terminator('\n').skip(1) {
            let event = crate::input::parse_event_line(line).expect("normalized row reparses");
            if let Some(batch) = crate::session::push_event(&mut cursor, event)
                .expect("normalized prefix remains ordered")
            {
                match crate::runtime::regional_step_optional(&mut runtime, &batch) {
                    Ok(Some(frame)) => frames.push(frame),
                    Ok(None) => source_only_receipts.push(batch.receipt_ns),
                    Err(error) => refused_receipts.push((batch.receipt_ns, error)),
                }
            }
        }
        if let Some(batch) =
            crate::session::flush_receipt_group(&mut cursor).expect("final normalized group closes")
        {
            match crate::runtime::regional_step_optional(&mut runtime, &batch) {
                Ok(Some(frame)) => frames.push(frame),
                Ok(None) => source_only_receipts.push(batch.receipt_ns),
                Err(error) => refused_receipts.push((batch.receipt_ns, error)),
            }
        }
        (frames, source_only_receipts, refused_receipts)
    }

    // REQ: OA-MIG-415
    #[test]
    fn ordered_adsb_decoder_preserves_oaf1_rows_older_than_receipt_header() {
        let row = test_support::valid_adsb_row(
            1_893_456_780_000_000_000,
            0xABCDEF,
            419_000_000,
            -873_000_000,
        );
        let make_frame = |receipt_ns, payload| RecordedFrame {
            source: RecordingSource::Adsb,
            stream_index: 0,
            receipt_ns,
            sequence: 1,
            jms_timestamp_ms: receipt_ns / 1_000_000,
            mono_ns: None,
            oaf_flags: oa_feed::FLAG_BYTES,
            byte_offset: 64,
            skipped_before: 0,
            kind: oa_feed::Kind::Message,
            payload,
        };
        let bad_time_row = oa_adsb::Row {
            time_ns: oa_adsb::TIME_MAX_NS,
            ..row
        };
        let source_rows = [bad_time_row, row];
        let mut reports = Reports::default();
        for source_row in &source_rows {
            reports_push(&mut reports, source_row);
        }
        let expected_dropped_ordinals = source_rows
            .iter()
            .enumerate()
            .filter(|(_, source_row)| source_row.time_ns >= oa_adsb::TIME_MAX_NS)
            .map(|(ordinal, _)| ordinal)
            .collect::<Vec<_>>();
        let expected_valid_ordinal = source_rows
            .iter()
            .position(|source_row| source_row.time_ns == row.time_ns)
            .expect("valid row is in fixture");
        let mut payload = Vec::new();
        encode_payload(&mut payload, &reports, 0, source_rows.len())
            .expect("synthetic row payload");
        let valid_frame = make_frame(row.time_ns, payload.clone());
        let valid =
            decode_ordered_adsb_frame(&valid_frame).expect("header time is a valid lower bound");
        let drop_summary = account_ordered_adsb_drops(&valid).expect("drop accounting summary");
        let (_, dropped, regressions, rows) = valid.into_parts();
        assert_eq!(dropped, expected_dropped_ordinals);
        assert!(!regressions);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row.time_ns, row.time_ns);
        assert_eq!(rows[0].merge_key().3, expected_valid_ordinal);
        assert_eq!(
            drop_summary.counts.adsb_rows_in,
            u64::try_from(source_rows.len()).expect("fixture count fits")
        );
        assert_eq!(
            drop_summary.counts.adsb_rows_dropped,
            u64::try_from(expected_dropped_ordinals.len()).expect("fixture count fits")
        );
        assert_eq!(
            drop_summary.quarantine.len(),
            expected_dropped_ordinals.len()
        );
        let dropped_record = drop_summary
            .quarantine
            .first()
            .expect("dropped row keeps source locator");
        assert_eq!(
            dropped_record.row_locator,
            u32::try_from(expected_dropped_ordinals[0]).expect("fixture ordinal fits") + 1
        );
        assert_eq!(
            dropped_record.event.identity.item_id,
            (valid_frame.byte_offset << QUARANTINE_ITEM_SHIFT)
                + u64::from(dropped_record.row_locator)
        );
        assert_eq!(
            dropped_record.event.reasons,
            ReasonFlags(REASON_SURVEILLANCE_INVALID)
        );
        assert_eq!(
            drop_summary.quarantine_stats[1]
                .reason_counts
                .iter()
                .sum::<u64>(),
            u64::try_from(expected_dropped_ordinals.len()).expect("fixture count fits")
        );
        assert!(drop_summary
            .quarantine
            .iter()
            .all(|record| !record.manual_handling_required));

        let later_header = make_frame(row.time_ns + 1, payload);
        let decoded = decode_ordered_adsb_frame(&later_header)
            .expect("OAF1 receipt later than source remains an admissible raw clock");
        let (_, _, _, older_rows) = decoded.into_parts();
        assert_eq!(older_rows.len(), 1);
        assert_eq!(older_rows[0].row.time_ns, row.time_ns);
        assert_eq!(older_rows[0].merge_key().3, expected_valid_ordinal);
    }

    fn row(id: RecordedIdentity, seq: u64) -> RecordedPosition {
        RecordedPosition {
            receipt_ns: 20,
            source_ns: 10,
            sequence: seq,
            address: 0xABCDEF,
            identity: id,
            centre: *b"ZAU1",
            latitude_e7: 410_000_000,
            longitude_e7: -870_000_000,
            altitude_ft: None,
            east_mmps: 123,
            north_mmps: -456,
            vertical_rate_fpm: Some(0),
            accuracy: PositionAccuracy::FIXED_10M,
            squawk: None,
        }
    }

    // REQ: OA-REG-027
    #[test]
    fn the_adapter_keeps_a_row_whose_altitude_is_outside_the_bounds_and_counts_it() {
        // -2,001 and 100,001 ft are 1 ft outside: the row is emitted with no altitude and no
        // rate (row() has rate Some(0)) and counted as invalid_altitude, not as an invalid record.
        // -2,000 and 100,000 ft are in: kept with their altitude, not counted.
        for (altitude, kept) in [
            (-2_001, false),
            (-2_000, true),
            (100_000, true),
            (100_001, false),
        ] {
            let mut position = row(RecordedIdentity::Unique { gufi: 0x1122 }, 1);
            position.altitude_ft = Some(altitude);
            let got = adapt_positions(&[position], 1).unwrap();
            assert_eq!(got.events.len(), 1, "{altitude}");
            assert_eq!(got.counts.emitted, 1, "{altitude}");
            assert_eq!(got.counts.invalid_record, 0, "{altitude}");
            assert_eq!(got.counts.invalid_altitude, u64::from(!kept), "{altitude}");
            let EventKind::Position {
                altitude_ft,
                vertical_rate_fpm,
                ..
            } = got.events[0].kind
            else {
                panic!("not a position");
            };
            assert_eq!(altitude_ft, kept.then_some(altitude), "{altitude}");
            assert_eq!(vertical_rate_fpm, kept.then_some(0), "{altitude}");
        }
    }

    #[test]
    fn one_row_adapter_does_not_initialize_sfdps_state() {
        // Mutation killed: allocate the SFDPS XML parser and decoder for an ADS-B-only row.
        let mut quality_cache = oa_track::adsb::AdsbQualityCache::default();
        let adapter = RecordedFrameAdapter::new(
            RecordingCounts::default(),
            1,
            *b"ZAU1",
            [0, 0],
            &mut quality_cache,
        )
        .unwrap();
        assert!(adapter.parser.is_none() && adapter.sfdps_decoder.is_none());
    }

    #[test]
    fn retains_input_order_and_source_clock_with_explicit_unknown_gufi() {
        let rows = [
            row(RecordedIdentity::Unique { gufi: 0x1122 }, 7),
            row(RecordedIdentity::Unique { gufi: 0x3344 }, 6),
        ];
        let got = adapt_positions(&rows, 2).unwrap();
        assert_eq!(
            got.events
                .iter()
                .map(|e| (e.sequence, e.source_ns, e.identity.flight_gufi))
                .collect::<Vec<_>>(),
            vec![(7, 10, 0x1122), (6, 10, 0x3344)]
        );
        assert_eq!(
            serialize_positions(&got.events).unwrap(),
            "OA-RS\t1\nv1\t20\t10\t7\tSURVEILLANCE\t00000000000000000000000000001122\tABCDEF\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0\tACCURACY\t10000\t2000\t0\tOK\nv1\t20\t10\t6\tSURVEILLANCE\t00000000000000000000000000003344\tABCDEF\tZAU1\tPOS\t410000000\t-870000000\t-\t123\t-456\t0\tACCURACY\t10000\t2000\t0\tOK\n"
        );
    }

    #[test]
    fn adapts_and_serializes_padded_three_character_surveillance_centre() {
        let mut source = row(RecordedIdentity::Unknown, 1);
        source.centre = *b"ZAU\0";
        let adapted = adapt_positions(&[source], 1).unwrap();
        assert_eq!(adapted.events.len(), 1);
        assert!(crate::input::is_valid_centre_code(
            &adapted.events[0].centre
        ));
        let serialized = serialize_positions(&adapted.events).unwrap();
        let row = serialized.split_terminator('\n').nth(1).unwrap();
        let reparsed = crate::input::parse_event_line(row).unwrap();
        assert_eq!(reparsed.centre, source.centre);
    }

    #[test]
    fn accounts_unknown_ambiguous_invalid_and_oversize_without_guessing() {
        let rows = [
            row(RecordedIdentity::Unknown, 1),
            row(RecordedIdentity::Ambiguous, 2),
            row(RecordedIdentity::Unique { gufi: 0 }, 3),
        ];
        let got = adapt_positions(&rows, 3).unwrap();
        assert_eq!(got.events.len(), 1);
        assert_eq!(got.events[0].identity.flight_gufi, 0);
        assert_eq!(got.counts.unknown_identity, 1);
        assert_eq!(got.counts.ambiguous_identity, 1);
        assert_eq!(got.counts.invalid_record, 1);
        let too_many = [
            row(RecordedIdentity::Unique { gufi: 1 }, 1),
            row(RecordedIdentity::Unique { gufi: 2 }, 2),
        ];
        let got = adapt_positions(&too_many, 1).unwrap();
        assert!(got.events.is_empty());
        assert_eq!(got.counts.over_capacity, 1);
    }

    #[test]
    fn empty_and_invalid_time_or_coordinate_have_exact_accounting() {
        let empty = adapt_positions(&[], 4).unwrap();
        assert!(empty.events.is_empty());
        assert_eq!(empty.counts, AdapterCounts::default());
        let mut bad_time = row(RecordedIdentity::Unique { gufi: 5 }, 1);
        bad_time.source_ns = 21;
        let mut bad_coordinate = row(RecordedIdentity::Unique { gufi: 6 }, 2);
        bad_coordinate.latitude_e7 = 900_000_001;
        let got = adapt_positions(&[bad_time, bad_coordinate], 2).unwrap();
        assert!(got.events.is_empty());
        assert_eq!(got.counts.examined, 2);
        assert_eq!(got.counts.invalid_record, 2);
        assert_eq!(
            event_storage_budget(DEVELOPMENT_RECORDING_BUDGET).unwrap(),
            core::mem::size_of::<NormalizedEvent>() * 100_000
        );
    }

    #[test]
    fn recorded_decoder_refusals_are_counted_by_source_and_no_event_is_fabricated() {
        let frames = [
            RecordedFrame {
                source: RecordingSource::Adsb,
                stream_index: 0,
                receipt_ns: 20,
                sequence: 1,
                jms_timestamp_ms: 0,
                mono_ns: None,
                oaf_flags: 0,
                byte_offset: 0,
                skipped_before: 0,
                kind: oa_feed::Kind::Message,
                payload: b"bad ADS-B payload".to_vec(),
            },
            RecordedFrame {
                source: RecordingSource::Sfdps,
                stream_index: 1,
                receipt_ns: 20,
                sequence: 1,
                jms_timestamp_ms: 0,
                mono_ns: None,
                oaf_flags: 0,
                byte_offset: 100,
                skipped_before: 0,
                kind: oa_feed::Kind::Message,
                payload: b"<not-xml".to_vec(),
            },
        ];
        let bytes = frames.iter().map(|frame| frame.payload.len() as u64).sum();
        let counts = RecordingCounts {
            total_decoded_bytes: bytes,
            ..RecordingCounts::default()
        };
        let got = adapt_recorded_frames(&frames, counts, 8, *b"ZAU1").unwrap();
        assert!(got.events.is_empty());
        assert!(got.provenance.is_empty());
        assert_eq!(got.counts.adsb_payload_refused, 1);
        assert_eq!(got.counts.sfdps_payload_refused, 1);
        assert_eq!(got.counts.events_emitted, 0);
        assert_eq!(got.quarantine.len(), 2);
        assert_eq!(got.quarantine_stats[0].queued, 1);
        assert_eq!(got.quarantine_stats[1].queued, 1);
        assert_eq!(got.quarantine_stats[2].accepted, 0);
    }

    // REQ: OA-REG-017
    #[test]
    fn fixm_capacity_and_receipt_group_losses_are_separate_and_later_frame_survives() {
        const OPEN: &str = r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#;
        let repeated_message = r#"<message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message>"#;
        let healthy_message = r#"<message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX1" source="TH" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">21111111-2222-3333-4444-555555555555</gufi><controllingUnit unitIdentifier="ZXX1"/></flight></message>"#;
        let mut xml = String::from(OPEN);
        for _ in 0..4_097 {
            xml.push_str(repeated_message);
        }
        xml.push_str("</ns5:MessageCollection>");
        let payload = xml.into_bytes();
        let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:05.250Z").unwrap();
        let receipt_ns = receipt_ms.checked_mul(1_000_000).unwrap();
        let later_xml = format!("{OPEN}{healthy_message}</ns5:MessageCollection>");
        let later_payload = later_xml.into_bytes();
        let later_receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:06.250Z").unwrap();
        let frames = [
            RecordedFrame {
                source: RecordingSource::Sfdps,
                stream_index: 0,
                receipt_ns,
                sequence: 1,
                jms_timestamp_ms: receipt_ms,
                mono_ns: None,
                oaf_flags: 0,
                byte_offset: 0,
                skipped_before: 0,
                kind: oa_feed::Kind::Message,
                payload: payload.clone(),
            },
            RecordedFrame {
                source: RecordingSource::Sfdps,
                stream_index: 0,
                receipt_ns: later_receipt_ms.checked_mul(1_000_000).unwrap(),
                sequence: 2,
                jms_timestamp_ms: later_receipt_ms,
                mono_ns: None,
                oaf_flags: 0,
                byte_offset: u64::try_from(payload.len()).unwrap(),
                skipped_before: 0,
                kind: oa_feed::Kind::Message,
                payload: later_payload.clone(),
            },
        ];
        let got = adapt_recorded_frames(
            &frames,
            RecordingCounts {
                total_decoded_bytes: u64::try_from(payload.len() + later_payload.len()).unwrap(),
                ..RecordingCounts::default()
            },
            5_000,
            *b"ZAU1",
        )
        .unwrap();

        assert_eq!(got.counts.sfdps_rows_decoded, 4_097);
        assert_eq!(got.counts.sfdps_rows_not_decoded_capacity, 1);
        // The two frames are one second apart: no receipt group is lost to the gap rule.
        assert_eq!(got.counts.receipt_gap_groups_refused, 0);
        assert_eq!(got.counts.receipt_gap_events_refused, 0);
        assert_eq!(got.events.len() as u64, got.counts.sfdps_rows_decoded);
        assert_eq!(got.counts.events_emitted, got.counts.sfdps_rows_decoded);
        assert_eq!(
            got.quarantine.len() as u64,
            got.counts.sfdps_rows_not_decoded_capacity
        );
        let capacity_loss = got
            .quarantine
            .iter()
            .find(|record| {
                record.frame_sequence == 1 && record.row_locator == QUARANTINE_FRAME_ROW_LOCATOR
            })
            .expect("capacity loss has a frame-level locator");
        assert_eq!(capacity_loss.event.reasons.0, REASON_RESOURCE_LIMIT);
        assert_eq!(
            got.quarantine_stats[0].queued,
            got.counts.sfdps_rows_not_decoded_capacity
        );
        assert!(
            got.quarantine_stats[0].queue_full_manual_events
                < got.counts.sfdps_rows_not_decoded_capacity
        );
    }

    #[test]
    fn full_source_queue_keeps_every_refusal_visible_for_manual_handling() {
        let frames = (0..=oa_quarantine::MAX_PENDING_PER_SOURCE)
            .map(|index| RecordedFrame {
                source: RecordingSource::Adsb,
                stream_index: 0,
                receipt_ns: 1_000_000_000,
                sequence: u64::try_from(index).unwrap(),
                jms_timestamp_ms: 1_000,
                mono_ns: None,
                oaf_flags: 0,
                byte_offset: u64::try_from(index * 32).unwrap(),
                skipped_before: 0,
                kind: oa_feed::Kind::Message,
                payload: b"bad ADS-B payload".to_vec(),
            })
            .collect::<Vec<_>>();
        let decoded_bytes = frames.iter().map(|frame| frame.payload.len() as u64).sum();
        let counts = RecordingCounts {
            total_decoded_bytes: decoded_bytes,
            ..RecordingCounts::default()
        };
        let got = adapt_recorded_frames(&frames, counts, 8, *b"ZAU1").unwrap();
        assert_eq!(got.counts.adsb_payload_refused, 129);
        assert_eq!(got.quarantine.len(), 129);
        assert_eq!(got.quarantine_stats[1].queued, 128);
        assert_eq!(got.quarantine_stats[1].queue_full_manual_events, 1);
        assert!(got
            .quarantine
            .iter()
            .take(128)
            .all(|item| !item.manual_handling_required));
        assert!(got.quarantine.last().unwrap().manual_handling_required);
    }

    #[test]
    fn only_lossless_sfdps_operations_map_to_normalized_flight_events() {
        use crate::input::FlightOperation;
        let set = normalized_flight_operation(NormalizedFlightOperationInput {
            kind: OP_ASSIGN,
            alt: Alt {
                form: ALT_SIMPLE,
                a_ft: 12_000,
                b_ft: 0,
            },
            plan_id: [0; 12],
            state: 0,
            unit_a: [0; 8],
            unit_b: [0; 8],
            address: 0,
            callsign: [0; 8],
            dep: [0; 12],
            arr: [0; 12],
            doubt: 0,
        });
        assert_eq!(
            set,
            Some((
                FlightOperation::AssignAltitude {
                    altitude_ft: 12_000
                },
                0
            ))
        );
        let block = normalized_flight_operation(NormalizedFlightOperationInput {
            kind: OP_ASSIGN,
            alt: Alt {
                form: oa_flight::ALT_BLOCK,
                a_ft: 10_000,
                b_ft: 14_000,
            },
            plan_id: [0; 12],
            state: 0,
            unit_a: [0; 8],
            unit_b: [0; 8],
            address: 0,
            callsign: [0; 8],
            dep: [0; 12],
            arr: [0; 12],
            doubt: 0,
        });
        assert_eq!(block, None);
        let initiation = normalized_flight_operation(NormalizedFlightOperationInput {
            kind: OP_HO_INITIATE,
            alt: Alt::default(),
            plan_id: [0; 12],
            state: 0,
            unit_a: *b"FROM    ",
            unit_b: *b"TO      ",
            address: 0,
            callsign: [0; 8],
            dep: [0; 12],
            arr: [0; 12],
            doubt: 0,
        });
        assert_eq!(initiation, None);
    }

    // REQ: OA-FLT-045
    #[test]
    fn doubt_operation_maps_to_a_normalized_event_and_is_never_unknown() {
        use crate::input::FlightOperation;
        // Expected: a non-empty mask inside DOUBT_ALL (63) maps to SetDoubt with that mask and no
        // address; an empty mask or a bit outside DOUBT_ALL (64) has no meaning and is refused.
        let input = |doubt| NormalizedFlightOperationInput {
            kind: OP_DOUBT,
            alt: Alt::default(),
            plan_id: [0; 12],
            state: 0,
            unit_a: [0; 8],
            unit_b: [0; 8],
            address: 0,
            callsign: [0; 8],
            dep: [0; 12],
            arr: [0; 12],
            doubt,
        };
        assert_eq!(
            normalized_flight_operation(input(oa_flight::DOUBT_OWNER | oa_flight::DOUBT_HANDOFF)),
            Some((FlightOperation::SetDoubt { mask: 48 }, 0))
        );
        assert_eq!(normalized_flight_operation(input(0)), None);
        assert_eq!(normalized_flight_operation(input(64)), None);
    }

    fn sfdps_short_codes_adaptation() -> (RecordedAdaptation, i64) {
        let xml = br#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="AH" system="SLC" timestamp="2030-01-02T03:04:05.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><departure><runwayPositionAndTime><runwayTime><actual time="2030-01-02T03:00:00Z"/></runwayTime></runwayPositionAndTime></departure><controllingUnit unitIdentifier="???"/></flight></message><message xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="TH" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi><flightPlan identifier="FP7"/><flightStatus fdpsFlightStatus="ACTIVE"/><flightIdentification aircraftIdentification="ABC123"/><aircraftDescription aircraftAddress="ABCDEF"/><controllingUnit unitIdentifier="ZXX" sectorIdentifier="03"/></flight></message></ns5:MessageCollection>"#;
        let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:07.250Z").unwrap();
        let receipt_ns = receipt_ms
            .checked_mul(1_000_000)
            .unwrap()
            .checked_add(1)
            .unwrap();
        let frame = RecordedFrame {
            source: RecordingSource::Sfdps,
            stream_index: 0,
            receipt_ns,
            sequence: 1,
            jms_timestamp_ms: receipt_ms,
            mono_ns: None,
            oaf_flags: 0,
            byte_offset: 0,
            skipped_before: 0,
            kind: oa_feed::Kind::Message,
            payload: xml.to_vec(),
        };
        let payload_len = u64::try_from(frame.payload.len()).unwrap();
        let counts = RecordingCounts {
            total_frames: 1,
            total_bytes: payload_len,
            total_decoded_bytes: payload_len,
            ..RecordingCounts::default()
        };
        (
            adapt_recorded_frames(&[frame], counts, 8, *b"ZAU1").unwrap(),
            receipt_ns,
        )
    }

    #[test]
    fn sfdps_short_codes_normalization_preserves_receipts_and_message_groups() {
        let (adapted, receipt_ns) = sfdps_short_codes_adaptation();
        assert_eq!(adapted.counts.sfdps_rows_decoded, 2);
        assert_eq!(adapted.counts.sfdps_rows_refused, 0);
        assert!(adapted.counts.sfdps_rows_positive_address > 0);
        assert!(adapted.counts.sfdps_rows_nonempty_callsign > 0);
        assert!(adapted.counts.sfdps_emitted_operations[usize::from(OP_ADDRESS)] > 0);
        assert!(adapted.counts.sfdps_emitted_operations[usize::from(OP_IDENTITY)] > 0);
        assert!(adapted
            .events
            .iter()
            .all(|event| event.input_receipt_ns == receipt_ns));
        assert!(adapted.events.iter().all(|event| {
            event.receipt_ns == receipt_ns + (NS_PER_SECOND - receipt_ns % NS_PER_SECOND)
        }));
        assert!(!adapted.events.is_empty());
        let first_message_id = adapted.events.first().unwrap().source_message_id;
        let second_message_id = adapted
            .events
            .iter()
            .find_map(|event| {
                (event.source_message_id != first_message_id).then_some(event.source_message_id)
            })
            .unwrap();
        let first_message_events = adapted
            .events
            .iter()
            .filter(|event| event.source_message_id == first_message_id)
            .count();
        let second_message_events = adapted
            .events
            .iter()
            .filter(|event| event.source_message_id == second_message_id)
            .count();
        assert!(first_message_events > 1);
        assert!(second_message_events > first_message_events);
        assert_ne!(first_message_id, second_message_id);
        assert!(adapted.events.iter().any(|event| {
            matches!(
                event.kind,
                EventKind::Flight(crate::input::FlightOperation::SetAddress)
            )
        }));
        assert!(adapted.events.iter().any(|event| {
            matches!(
                event.kind,
                EventKind::Flight(crate::input::FlightOperation::SetIdentity { callsign, .. })
                    if callsign != [0; 8]
            )
        }));
        let event = adapted.events[0];
        assert!(crate::input::is_valid_centre_code(&event.centre));
        assert_eq!(&event.centre[..3], b"ZXX");
        assert_eq!(event.centre[3], 0);
        assert!(adapted.events.iter().any(|event| {
            matches!(
                event.kind,
                EventKind::Flight(crate::input::FlightOperation::Depart)
            )
        }));
        assert!(adapted.events.iter().any(|event| {
            matches!(
                event.kind,
                EventKind::Flight(crate::input::FlightOperation::SetOwnerParts {
                    unit_code,
                    sector_code
                }) if unit_code == *b"ZXX\0" && sector_code == *b"03\0\0"
            )
        }));
        let serialized = serialize_recorded_events(&adapted.events).unwrap();
        let mut reparsed = Vec::new();
        for row in serialized.split_terminator('\n').skip(1) {
            reparsed.push(crate::input::parse_event_line(row).unwrap());
        }
        assert_eq!(reparsed, adapted.events);
    }

    // REQ: OA-FLT-045
    #[test]
    fn sfdps_doubt_operation_is_emitted_serialized_applied_and_reaches_the_view() {
        // The first message states `unitIdentifier="???"`, an unreadable owner, so the importer
        // must emit one doubt operation carrying the owner bit with it. Expected: it is counted as
        // emitted, never as unsupported, no row is refused, it survives serialization, and once
        // applied the session view of that flight carries DOUBT_OWNER. The second message states
        // a valid owner, so applying it clears the bit.
        let (adapted, _) = sfdps_short_codes_adaptation();
        let doubt_index = usize::from(OP_DOUBT);
        assert!(adapted.counts.sfdps_emitted_operations[doubt_index] >= 1);
        assert_eq!(adapted.counts.unsupported_operations[doubt_index], 0);
        assert_eq!(adapted.counts.sfdps_rows_refused, 0);
        let doubts: Vec<_> = adapted
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event.kind,
                    EventKind::Flight(crate::input::FlightOperation::SetDoubt { .. })
                )
            })
            .collect();
        assert!(doubts.iter().any(|event| matches!(
            event.kind,
            EventKind::Flight(crate::input::FlightOperation::SetDoubt { mask })
                if mask & oa_flight::DOUBT_OWNER != 0
        )));
        let serialized = serialize_recorded_events(&adapted.events).unwrap();
        let reparsed: Vec<_> = serialized
            .split_terminator('\n')
            .skip(1)
            .map(|row| crate::input::parse_event_line(row).unwrap())
            .collect();
        assert_eq!(reparsed, adapted.events);

        let mut driver = crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
            flight_capacity: 8,
            refusal_log_capacity: 16,
            conflict_log_capacity: 16,
        })
        .unwrap();
        let gufi = oa_fixm::parse_uuid(b"11111111-2222-3333-4444-555555555555").unwrap();
        let first_message = adapted.events[0].source_message_id;
        let cutoff_ms = adapted.events.last().unwrap().receipt_ns / 1_000_000;
        let mut checked_first = false;
        for event in &adapted.events {
            if !checked_first && event.source_message_id != first_message {
                let view =
                    crate::flight::flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms)
                        .unwrap();
                assert!(view.in_doubt(oa_flight::DOUBT_OWNER));
                checked_first = true;
            }
            let outcome = crate::flight::flight_apply_event(&mut driver, event).unwrap();
            assert!(matches!(
                outcome.operation,
                Some(oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged)
            ));
        }
        assert!(checked_first);
        let view =
            crate::flight::flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms).unwrap();
        assert!(!view.in_doubt(oa_flight::DOUBT_OWNER));
    }

    #[test]
    fn sfdps_short_codes_lifecycle_and_unknown_owner_reach_the_flight_table() {
        let (adapted, _) = sfdps_short_codes_adaptation();
        assert_eq!(adapted.counts.sfdps_owner_unknown, 1);
        let serialized = serialize_recorded_events(&adapted.events).unwrap();
        let mut reparsed = Vec::new();
        for row in serialized.split_terminator('\n').skip(1) {
            reparsed.push(crate::input::parse_event_line(row).unwrap());
        }

        let mut driver = crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
            flight_capacity: 8,
            refusal_log_capacity: 16,
            conflict_log_capacity: 16,
        })
        .unwrap();
        for event in &reparsed {
            let outcome = crate::flight::flight_apply_event(&mut driver, event).unwrap();
            assert!(
                matches!(
                    outcome.operation,
                    Some(oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged)
                ),
                "flight consumer refused {:?} as {:?}",
                event.kind,
                outcome.operation
            );
            assert_eq!(outcome.adapter_refusal, None);
        }
        let gufi = oa_fixm::parse_uuid(b"11111111-2222-3333-4444-555555555555").unwrap();
        let cutoff_ms = adapted.events[0].receipt_ns / 1_000_000;
        let view =
            crate::flight::flight_view_for_gufi(&mut driver, gufi, *b"ZXX\0", cutoff_ms).unwrap();
        assert_eq!(view.plan_state, oa_flight::ST_DEPARTED);
        assert_eq!(view.address, u32::from_str_radix("ABCDEF", 16).unwrap());
        assert_eq!(view.callsign.get(..6), Some(&b"ABC123"[..]));
        assert_eq!(view.departure, [0; 12]);
        assert_eq!(view.arrival, [0; 12]);
        let mut joined_views = Vec::with_capacity(8);
        let joined = crate::flight::flight_views_for_address(
            &mut driver,
            view.address,
            *b"ZXX\0",
            cutoff_ms,
            &mut joined_views,
        );
        assert_eq!(joined.status, crate::flight::FlightViewStatus::Found);
        assert!(joined.claimants > 0);
        assert_eq!(joined_views.len(), joined.claimants);
        let unmatched = crate::flight::flight_views_for_address(
            &mut driver,
            view.address.saturating_add(1),
            *b"ZXX\0",
            cutoff_ms,
            &mut joined_views,
        );
        assert_eq!(
            unmatched.status,
            crate::flight::FlightViewStatus::UnknownFlight
        );
        assert!(joined_views.is_empty());
        assert_eq!(&view.plan_id[..3], b"FP7");
        assert_eq!(view.plan_id[3], 0);
        assert_eq!(view.owner_unit, [b'Z', b'X', b'X', 0, b'0', b'3', 0, 0]);
    }

    #[test]
    fn source_message_identity_groups_operations_without_merging_messages() {
        // Kills substituting per-operation sequence IDs (plan→depart must share a core stamp)
        // and substituting receipt time (a distinct same-stamp message must still be refused).
        let first_message = 41u64;
        let second_message = first_message + 1;
        let common = "2000000000\t1000000000";
        let prefix = "FLIGHT\t00000000000000000000000000000001\t000000\tZXX\tFLIGHT";
        let first_depart_sequence = first_message + 1;
        let rows = [
            format!(
                "v1\t{common}\t{first_message}\t{prefix}\tPLAN\tFP7\t2\tSRCMSG\t{first_message}"
            ),
            format!(
                "v1\t{common}\t{first_depart_sequence}\t{prefix}\tDEPART\tSRCMSG\t{first_message}"
            ),
            format!("v1\t{common}\t{second_message}\t{prefix}\tCOMPLETE\tSRCMSG\t{second_message}"),
        ];
        let events = rows
            .iter()
            .map(|row| crate::input::parse_event_line(row).unwrap())
            .collect::<Vec<_>>();
        let encoded = serialize_recorded_events(&events).unwrap();
        let reparsed = encoded
            .split_terminator('\n')
            .skip(1)
            .map(crate::input::parse_event_line)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(reparsed, events);

        let mut invalid_identity = *events.first().unwrap();
        invalid_identity.sequence = first_message - 1;
        let mut validation_driver =
            crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
                flight_capacity: 2,
                refusal_log_capacity: 4,
                conflict_log_capacity: 4,
            })
            .unwrap();
        assert_eq!(
            crate::flight::flight_apply_event(&mut validation_driver, &invalid_identity),
            Err(crate::flight::FlightDriverError::InvalidBatchOrder)
        );

        let mut driver = crate::flight::flight_driver_new(crate::flight::FlightDriverConfig {
            flight_capacity: 2,
            refusal_log_capacity: 4,
            conflict_log_capacity: 4,
        })
        .unwrap();
        for event in reparsed.iter().take(2) {
            let outcome = crate::flight::flight_apply_event(&mut driver, event).unwrap();
            assert!(matches!(
                outcome.operation,
                Some(oa_flight::Outcome::Applied | oa_flight::Outcome::Unchanged)
            ));
        }
        let distinct_message = reparsed.get(2).unwrap();
        let outcome = crate::flight::flight_apply_event(&mut driver, distinct_message).unwrap();
        assert_eq!(
            outcome.operation,
            Some(oa_flight::Outcome::Refused(
                oa_flight::R_SAME_STAMP_DIFFERENT
            ))
        );
    }

    #[test]
    fn serializes_flight_events_and_exact_frame_provenance() {
        use crate::input::FlightOperation;
        let event = NormalizedEvent {
            receipt_ns: 20,
            input_receipt_ns: 20,
            source_ns: 10,
            sequence: 3,
            source_message_id: None,
            source: SourceKind::Flight,
            identity: Identity {
                flight_gufi: 0x123,
                aircraft_address: 0,
            },
            centre: *b"ZAU1",
            kind: EventKind::Flight(FlightOperation::SetOwner {
                unit: *b"SECTOR1\0",
            }),
        };
        let expected = "OA-RS\t1\nv1\t20\t10\t3\tFLIGHT\t00000000000000000000000000000123\t000000\tZAU1\tFLIGHT\tOWNER\tSECTOR1\n";
        assert_eq!(serialize_recorded_events(&[event]).unwrap(), expected);
        let origin = EventProvenance {
            source: RecordingSource::Sfdps,
            stream_index: 1,
            frame_sequence: 42,
            input_receipt_ns: 1_234_567_890,
            jms_timestamp_ms: 9,
            mono_ns: Some(88),
            oaf_flags: 2,
            frame_byte_offset: 1234,
            skipped_before: 5,
            emitted_item_ordinal: 7,
            native_flags: 0x12,
            native_source: *b"TR",
        };
        let stream = crate::recordings_reader::RecordingStreamProvenance {
            source: RecordingSource::Sfdps,
            stream_index: 1,
            sha256: [0xAB; 32],
            compressed_bytes: 80,
            decoded_bytes: 80,
            gzip: false,
        };
        let manifest = serialize_provenance(&[event], &[origin], &[stream]).unwrap();
        assert_eq!(
            manifest,
            format!(
                "OA-RS-PROVENANCE\t1\nSTREAM\t1\tSFDPS\t{}\t80\t80\t0\nEVENT\t0\tFLIGHT\t3\tSFDPS\t1\t42\t1234567890\t1234\t9\t88\t02\t5\t7\t00000012\t5452\n",
                "ab".repeat(32)
            )
        );
    }

    // REQ: OA-RPL-037
    #[test]
    fn numeric_baro_and_category_select_adsb_position_admission() {
        // Explicit ground wins; a usable numeric baro is airborne whatever the category.
        assert_eq!(adsb_ground_class(F_GROUND, 0, 0), AdsGroundClass::Ground);
        assert_eq!(adsb_ground_class(0, 12_000, 0), AdsGroundClass::Airborne);
        assert_eq!(adsb_ground_class(0, 12_000, 0xc2), AdsGroundClass::Airborne);
        // No usable baro (absent, or outside -2,000..=100,000 ft): tracked, altitude unknown,
        // unless the category is surface emergency/service vehicle (C1, C2) or point, cluster or
        // line obstacle (C3, C4, C5). C0 (no information), C6, A3, B1 and an absent category (0)
        // are all tracked: hiding a real aircraft is the worse error.
        for category in [0x00, 0xa3, 0xb1, 0xc0, 0xc6, 0xd1, 0xff] {
            assert_eq!(
                adsb_ground_class(0, NONE_I32, category),
                AdsGroundClass::AirborneNoBaro
            );
        }
        assert_eq!(
            adsb_ground_class(0, -2_500, 0),
            AdsGroundClass::AirborneNoBaro
        );
        assert_eq!(
            adsb_ground_class(0, 100_001, 0),
            AdsGroundClass::AirborneNoBaro
        );
        for category in 0xc1..=0xc5 {
            assert_eq!(
                adsb_ground_class(0, NONE_I32, category),
                AdsGroundClass::SurfaceOrObstacle
            );
        }
        // Stale does not change the class: a stale row without altitude is tracked horizontally,
        // and a stale ground row is still ground evidence.
        assert_eq!(
            adsb_ground_class(F_STALE, NONE_I32, 0),
            AdsGroundClass::AirborneNoBaro
        );
        assert_eq!(
            adsb_ground_class(F_STALE | F_GROUND, NONE_I32, 0),
            AdsGroundClass::Ground
        );
    }

    // Kills dropping ground rows and replacing the raw receipt with its issue cutoff; also
    // exercises the recorded-event parser's sealed-window refusal on the preserved raw receipt.
    // REQ: OA-REG-011
    #[test]
    fn recorded_adsb_ground_row_emits_only_ground_transition() {
        let base_ns = 1_893_456_780_000_000_000i64;
        let raw_receipt_ns = base_ns + 999_999_999;
        let source = oa_adsb::Row {
            flags: F_GROUND,
            baro_alt_ft: NONE_I32,
            gs_dkt: 100,
            ..test_support::valid_adsb_row(raw_receipt_ns, 0xABCDEF, 0, 0)
        };
        let frame = test_support::adsb_frame(1, 0, 1, raw_receipt_ns, None, 0, &[source])
            .expect("one ground source row encodes");
        let adapted = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len()).expect("payload length"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("explicit ground row adapts");
        assert_eq!(adapted.events.len(), 1);
        assert_eq!(adapted.events[0].identity.aircraft_address, source.icao);
        assert_eq!(adapted.events[0].identity.flight_gufi, 0);
        assert_eq!(adapted.events[0].source_ns, source.time_ns);
        assert_eq!(adapted.events[0].receipt_ns, raw_receipt_ns + 1);
        assert_eq!(adapted.events[0].input_receipt_ns, raw_receipt_ns);
        assert_eq!(adapted.events[0].kind, EventKind::Ground);
        let provenance = adapted.provenance.first().expect("ground provenance row");
        assert_eq!(provenance.emitted_item_ordinal, 0);
        assert_eq!(provenance.input_receipt_ns, raw_receipt_ns);
        assert_eq!(provenance.native_flags, u32::from(F_GROUND));
        assert_eq!(adapted.counts.adsb_ground_excluded, 1);
        assert_eq!(adapted.counts.adsb_unknown_ground_refused, 0);

        let serialized = serialize_recorded_events(&adapted.events).expect("ground row serializes");
        let row = serialized
            .lines()
            .nth(1)
            .expect("serialized ground event row");
        let reparsed = crate::input::parse_event_line(row).expect("ground row roundtrips");
        assert_eq!(reparsed, adapted.events[0]);

        let sealed = oa_sealed::Sealed::production()
            .windows()
            .first()
            .expect("production sealed interval");
        let mut sealed_raw = adapted.events[0];
        sealed_raw.source_ns = sealed.from_ns - 1;
        sealed_raw.input_receipt_ns = sealed.from_ns;
        sealed_raw.receipt_ns = sealed.from_ns + 1;
        let serialized = serialize_recorded_events(&[sealed_raw]).expect("ground row serializes");
        let row = serialized
            .lines()
            .nth(1)
            .expect("serialized sealed ground event row");
        assert_eq!(
            crate::input::parse_event_line(row),
            Err(crate::input::InputError::SealedTimestamp)
        );
    }

    // Kills discarding a stale ground row: stale rows are admitted like any other.
    // REQ: OA-RPL-037
    #[test]
    fn stale_ground_row_is_admitted_as_ground_evidence() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let mut source = test_support::valid_adsb_row(source_ns, 0xABCDEF, 0, 0);
        source.flags |= F_GROUND | F_STALE;
        source.baro_alt_ft = NONE_I32;
        source.gs_dkt = 100;
        let receipt_ns = source_ns + 500_000_000;
        let frame = test_support::adsb_frame(2, 0, 1, receipt_ns, Some(1), 0, &[source])
            .expect("stale ground row encodes");

        let adapted = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len())
                    .expect("fixture payload length fits"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("stale row is admitted as one source item");

        // A stale flag no longer removes a row: the ground report is published as evidence.
        assert_eq!(adapted.events.len(), 1);
        assert_eq!(adapted.events[0].kind, EventKind::Ground);
        assert_eq!(adapted.counts.adsb_ground_excluded, 1);
        assert_eq!(
            adapted.counts.adsb_quality_removed[oa_track::adsb::REM_STALE],
            0
        );
        assert!(adapted.quarantine.is_empty());
    }

    fn adapt_single_row(row: oa_adsb::Row, receipt_ns: i64) -> RecordedAdaptation {
        let frame = test_support::adsb_frame(2, 0, 1, receipt_ns, Some(1), 0, &[row])
            .expect("one row encodes");
        adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len())
                    .expect("fixture payload length fits"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("one row adapts")
    }

    // Kills trusting a ground flag over a speed no surface movement reaches: 300 kt (3000 dkt) on
    // the ground is ground-unknown and counted; 10 kt stays ground evidence.
    // REQ: OA-REG-022
    #[test]
    fn a_ground_row_above_250_knots_is_ground_unknown_and_counted() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let ground_at = |gs_dkt| oa_adsb::Row {
            flags: F_GROUND,
            baro_alt_ft: NONE_I32,
            gs_dkt,
            ..test_support::valid_adsb_row(source_ns, 0xABCDEF, 0, 0)
        };
        let fast = adapt_single_row(ground_at(3_000), source_ns);
        assert_eq!(fast.events.len(), 1);
        assert_eq!(fast.events[0].kind, EventKind::GroundUnknown);
        assert_eq!(fast.counts.adsb_ground_contradicted, 1);
        let slow = adapt_single_row(ground_at(100), source_ns);
        assert_eq!(slow.events[0].kind, EventKind::Ground);
        assert_eq!(slow.counts.adsb_ground_contradicted, 0);
    }

    // Kills a missing or zero-tolerance source-time bound: a row stamped 2.5 s after its receipt
    // is refused and counted, one stamped 1.5 s after is admitted.
    // REQ: OA-REG-023
    #[test]
    fn a_row_more_than_two_seconds_after_receipt_is_refused_and_counted() {
        let receipt_ns = 1_893_456_780_000_000_000i64;
        let row_at = |ahead_ns: i64| {
            test_support::valid_adsb_row(receipt_ns + ahead_ns, 0xABCDEF, 419_000_000, -873_000_000)
        };
        let refused = adapt_single_row(row_at(2_500_000_000), receipt_ns);
        assert!(refused.events.is_empty());
        assert_eq!(refused.counts.adsb_source_ahead_refused, 1);
        assert_eq!(refused.quarantine.len(), 1);
        let admitted = adapt_single_row(row_at(1_500_000_000), receipt_ns);
        assert_eq!(admitted.events.len(), 1);
        assert_eq!(admitted.counts.adsb_source_ahead_refused, 0);
    }

    // Kills dropping a position solely because it lacks velocity or passes no quality bar: every
    // row with a valid position is admitted as a position, flagged when it is below the bar.
    // REQ: OA-RPL-037
    #[test]
    fn rows_without_velocity_or_quality_are_admitted_as_positions_with_their_own_accuracy() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let adapt_row = |source: oa_adsb::Row| {
            let has_valid_position = source.icao != 0
                && (-900_000_000..=900_000_000).contains(&source.lat_e7)
                && (-1_800_000_000..=1_800_000_000).contains(&source.lon_e7);
            let mut rows = Vec::with_capacity(2);
            if has_valid_position {
                rows.push(oa_adsb::Row {
                    flags: F_GROUND,
                    baro_alt_ft: NONE_I32,
                    gs_dkt: 100,
                    ..test_support::valid_adsb_row(source_ns - 1, source.icao, 0, 0)
                });
            }
            rows.push(source);
            let receipt_ns = rows.first().map_or(source_ns, |row| row.time_ns);
            let frame = test_support::adsb_frame(1, 0, 1, receipt_ns, None, 0, &rows)
                .expect("source rows encode");
            let recording_counts = RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len())
                    .expect("fixture payload length fits"),
                ..RecordingCounts::default()
            };
            adapt_recorded_frames(core::slice::from_ref(&frame), recording_counts, 4, *b"ZAU1")
                .expect("synthetic source row is adapted")
        };

        let mut missing_velocity =
            test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
        missing_velocity.gs_dkt = oa_adsb::NONE_U16;
        let mut quality_rejected =
            test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
        quality_rejected.nac_p = 0;
        let mut non_adsb_source =
            test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
        let mlat_source = oa_adsb::SOURCE_NAMES
            .iter()
            .position(|&name| name == "mlat")
            .and_then(|index| u8::try_from(index).ok())
            .expect("the fixture source table names MLAT");
        non_adsb_source.source = mlat_source;

        // Expected accuracy: the passing row has velocity unknown and meets the bar; NACp 0 and
        // a non-ADS-B source fall to 926 m EPU, i.e. 926 / 2.4477 m = 378_307 mm.
        for (source, low_quality, has_velocity) in [
            (missing_velocity, false, false),
            (quality_rejected, true, true),
            (non_adsb_source, true, true),
        ] {
            let adapted = adapt_row(source);
            assert_eq!(adapted.events.len(), 2);
            assert_eq!(
                adapted.events.first().map(|event| event.kind),
                Some(EventKind::Ground)
            );
            let tracked = adapted.events.get(1).expect("position event exists");
            let provenance = adapted
                .provenance
                .get(1)
                .expect("position provenance exists");
            let EventKind::Position { accuracy, .. } = tracked.kind else {
                panic!("the row is admitted as a position");
            };
            assert_eq!(accuracy.low_quality, low_quality);
            assert_eq!(accuracy.has_velocity, has_velocity);
            if low_quality {
                assert_eq!(accuracy.pos_sigma_mm, 378_307);
            }
            assert_eq!(tracked.identity.aircraft_address, source.icao);
            assert_eq!(tracked.source_ns, source_ns);
            assert_eq!(tracked.input_receipt_ns, source_ns);
            assert_eq!(provenance.emitted_item_ordinal, 1);
            assert_eq!(provenance.native_source, [source.source, 0]);
            assert_eq!(
                adapted.counts.adsb_quality_removed[oa_track::adsb::REM_SOURCE],
                0
            );
            assert_eq!(
                adapted.counts.adsb_velocity_unavailable,
                u64::from(!has_velocity)
            );
            assert!(serialize_recorded_events(&adapted.events)
                .expect("position row serializes")
                .contains("\tACCURACY\t"));
        }

        let mut no_identity = missing_velocity;
        no_identity.icao = 0;
        let rejected_identity = adapt_row(no_identity);
        assert!(rejected_identity.events.is_empty());

        let unseeded = test_support::adsb_frame(1, 0, 1, source_ns, None, 0, &[missing_velocity])
            .expect("unseeded horizontal fixture encodes");
        let unseeded_result = adapt_recorded_frames(
            core::slice::from_ref(&unseeded),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(unseeded.payload.len())
                    .expect("fixture payload size fits"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("valid unseeded row is admitted");
        assert_eq!(unseeded_result.events.len(), 1);
        assert!(matches!(
            unseeded_result.events.first().map(|event| event.kind),
            Some(EventKind::Position { .. })
        ));

        let mut malformed_position = missing_velocity;
        malformed_position.lat_e7 = 910_000_000;
        let rejected_position = adapt_row(malformed_position);
        assert!(rejected_position.events.is_empty());
        assert_eq!(rejected_position.quarantine.len(), 1);
    }

    fn adapt_no_baro_rows(rows: &[oa_adsb::Row], receipts: &[i64]) -> RecordedAdaptation {
        let frames: Vec<_> = rows
            .iter()
            .zip(receipts)
            .enumerate()
            .map(|(index, (row, &receipt_ns))| {
                test_support::adsb_frame(
                    1,
                    0,
                    u64::try_from(index).expect("small fixture index") + 1,
                    receipt_ns,
                    None,
                    u64::try_from(index).expect("small fixture index") * 4096,
                    core::slice::from_ref(row),
                )
                .expect("no-baro source row encodes")
            })
            .collect();
        let total_decoded_bytes = frames
            .iter()
            .map(|frame| u64::try_from(frame.payload.len()).expect("payload length"))
            .sum();
        adapt_recorded_frames(
            &frames,
            RecordingCounts {
                total_decoded_bytes,
                ..RecordingCounts::default()
            },
            16,
            *b"ZAU1",
        )
        .expect("no-baro rows adapt")
    }

    // Kills treating a non-ground row without barometric altitude as unknown-ground evidence: an
    // airborne aircraft would then never reach the tracker, scope, conflict alert or MSAW.
    // REQ: OA-RPL-037
    #[test]
    fn airborne_row_without_baro_becomes_a_position_and_a_confirmed_altitude_unknown_track() {
        let base_ns = 1_893_456_780_000_000_000i64;
        // Four rows one second apart, category A3, geometric altitude only. gs_dkt 4500 is
        // 450.0 kt at track 90.0 deg: 450 * 0.514444 = 231.5 m/s east, 0 north. In one second
        // that is 231.5 m = 231.5 / (111_320 * cos 41 deg = 84_016 m/deg) = 0.002755 deg
        // = about 27_500 e7-degrees of longitude, so the rows are mutually consistent.
        let rows: Vec<_> = (0..4i64)
            .map(|k| oa_adsb::Row {
                baro_alt_ft: NONE_I32,
                geom_alt_ft: 12_000,
                category: 0xa3,
                ..test_support::valid_adsb_row(
                    base_ns + k * 1_000_000_000,
                    0xABCDEF,
                    410_000_000,
                    -870_000_000 + 27_500 * i32::try_from(k).expect("small index"),
                )
            })
            .collect();
        let receipts: Vec<_> = rows.iter().map(|row| row.time_ns).collect();
        let adapted = adapt_no_baro_rows(&rows, &receipts);
        // Every row is a Position (4 events), none is ground evidence, none is counted refused.
        assert_eq!(adapted.events.len(), 4);
        assert_eq!(adapted.counts.adsb_unknown_ground_refused, 0);
        assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 0);
        assert!(adapted.quarantine.is_empty());
        for (event, row) in adapted.events.iter().zip(&rows) {
            let EventKind::Position {
                latitude_e7,
                longitude_e7,
                altitude_ft,
                east_mmps,
                north_mmps,
                vertical_rate_fpm,
                ..
            } = event.kind
            else {
                panic!(
                    "a no-baro airborne row must be a position, got {:?}",
                    event.kind
                );
            };
            assert_eq!((latitude_e7, longitude_e7), (row.lat_e7, row.lon_e7));
            // The geometric 12,000 ft is not published as the altitude; the rate has none.
            assert_eq!((altitude_ft, vertical_rate_fpm), (None, None));
            assert!((231_400..=231_600).contains(&east_mmps), "{east_mmps}");
            assert!(north_mmps.abs() <= 1, "{north_mmps}");
        }

        // Fed to the tracker, the events give one confirmed track with no altitude.
        let mut s = crate::surveillance::surveillance_new(
            crate::cli::synthetic_model().expect("synthetic model"),
            crate::surveillance::SurveillanceConfig {
                centre_lat_e7: 410_000_000,
                centre_lon_e7: -870_000_000,
                range_nm: 100.0,
            },
        )
        .expect("surveillance setup");
        let mut frame = None;
        for event in &adapted.events {
            crate::surveillance::surveillance_begin(&mut s, event.receipt_ns)
                .expect("frame begins");
            crate::surveillance::surveillance_event(&mut s, event).expect("position admitted");
            frame = Some(crate::surveillance::surveillance_finish(&mut s, None).expect("frame"));
        }
        let frame = frame.expect("four frames ran");
        assert_eq!(frame.tracks.len(), 1);
        assert_eq!(frame.tracks[0].address, 0xABCDEF);
        assert_eq!(frame.tracks[0].altitude_ft, NONE_I32);
        assert_eq!(frame.flags[0] & oa_track::O_HAS_ALT, 0);
        assert_eq!(frame.measurement_rejections, 0);

        // A barometric value outside -2,000..=100,000 ft is also unusable: tracked, no altitude,
        // and the vertical rate that pairs with it is dropped.
        for baro in [-2_500, 100_001] {
            let row = oa_adsb::Row {
                baro_alt_ft: baro,
                vrate_fpm: 600,
                ..test_support::valid_adsb_row(base_ns, 0xABCDEF, 410_000_000, -870_000_000)
            };
            let adapted = adapt_no_baro_rows(&[row], &[base_ns]);
            assert_eq!(adapted.events.len(), 1, "{baro}");
            assert!(
                matches!(
                    adapted.events[0].kind,
                    EventKind::Position {
                        altitude_ft: None,
                        vertical_rate_fpm: None,
                        ..
                    }
                ),
                "{baro}: {:?}",
                adapted.events[0].kind
            );
        }
    }

    // Kills tracking a surface vehicle or obstacle as an aircraft, and dropping it unreported.
    // REQ: OA-RPL-037
    #[test]
    fn surface_vehicle_and_obstacle_rows_without_baro_stay_ground_unknown_and_are_counted() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let row_with = |category: u8, baro_alt_ft: i32| oa_adsb::Row {
            baro_alt_ft,
            category,
            ..test_support::valid_adsb_row(source_ns, 0xABCDEF, 410_000_000, -870_000_000)
        };
        // C1 surface emergency vehicle, C2 surface service vehicle, C3 point obstacle, C4 cluster
        // obstacle, C5 line obstacle: one row each, so each adaptation counts exactly 1.
        for category in 0xc1..=0xc5u8 {
            let adapted = adapt_no_baro_rows(&[row_with(category, NONE_I32)], &[source_ns]);
            assert_eq!(adapted.events.len(), 1, "{category:#x}");
            assert_eq!(adapted.events[0].kind, EventKind::GroundUnknown);
            assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 1);
            assert_eq!(adapted.counts.adsb_unknown_ground_refused, 0);
        }
        // C0 (no information), C6 (reserved), an absent category and an aircraft class are
        // tracked: 1 position event, count 0.
        for category in [0xc0, 0xc6, 0x00, 0xa1] {
            let adapted = adapt_no_baro_rows(&[row_with(category, NONE_I32)], &[source_ns]);
            assert!(
                matches!(adapted.events[0].kind, EventKind::Position { .. }),
                "{category:#x}"
            );
            assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 0);
        }
        // With a usable barometric altitude the category does not change today's handling.
        let adapted = adapt_no_baro_rows(&[row_with(0xc2, 35_000)], &[source_ns]);
        assert!(matches!(adapted.events[0].kind, EventKind::Position { .. }));
        assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 0);
        // An unusable identity is refused and counted as such, and the category count still
        // reflects the classification (1): the row is never silently dropped.
        let mut no_identity = row_with(0xc2, NONE_I32);
        no_identity.icao = 0xFFFFFF;
        let adapted = adapt_no_baro_rows(&[no_identity], &[source_ns]);
        assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 1);
    }

    // Kills discarding a stale no-baro row: it is tracked horizontally like any other.
    // REQ: OA-RPL-037
    #[test]
    fn stale_row_without_baro_is_tracked_horizontally() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let row = oa_adsb::Row {
            flags: F_STALE,
            baro_alt_ft: NONE_I32,
            category: 0xa3,
            ..test_support::valid_adsb_row(source_ns, 0xABCDEF, 410_000_000, -870_000_000)
        };
        let adapted = adapt_no_baro_rows(&[row], &[source_ns + 500_000_000]);
        // One stale row: not removed, not quarantined, published once as a position.
        assert_eq!(adapted.events.len(), 1);
        assert!(matches!(adapted.events[0].kind, EventKind::Position { .. }));
        assert_eq!(
            adapted.counts.adsb_quality_removed[oa_track::adsb::REM_STALE],
            0
        );
        assert!(adapted.quarantine.is_empty());
        assert_eq!(adapted.counts.adsb_surface_obstacle_no_baro, 0);
    }

    // The importer emits source evidence without shadowing runtime-owned phase capacity.
    // REQ: OA-RPL-037
    #[test]
    fn ground_phase_candidates_do_not_use_an_importer_side_capacity() {
        const LEGACY_PROFILE_TRACKS: usize = 32;
        let base = 1_893_456_780_000_000_000i64;
        let drop_after = oa_track::DEFAULT_CONFIG.drop_after_ns;
        let half_life = drop_after / 2;
        let position_time = base
            .checked_add(half_life)
            .expect("position time remains in epoch");
        let make_ground = |time_ns, address| oa_adsb::Row {
            flags: F_GROUND,
            baro_alt_ft: NONE_I32,
            gs_dkt: 100,
            ..test_support::valid_adsb_row(time_ns, address, 0, 0)
        };
        let make_frame = |version, sequence, receipt_ns, mono_ns, rows: &[oa_adsb::Row]| {
            test_support::adsb_frame(
                version,
                0,
                sequence,
                receipt_ns,
                mono_ns,
                sequence.saturating_mul(128),
                rows,
            )
            .expect("phase-ledger frame encodes")
        };
        let grounds = (0..LEGACY_PROFILE_TRACKS)
            .map(|index| {
                make_ground(
                    position_time,
                    0x100000 + u32::try_from(index).expect("phase address fits"),
                )
            })
            .collect::<Vec<_>>();
        let candidate = 0x200000;
        let position =
            test_support::valid_adsb_row(position_time, 0x100000, 419_000_000, -873_000_000);
        let position_before_expiry = test_support::valid_adsb_row(
            position_time + half_life,
            0x100000,
            419_000_000,
            -873_000_000,
        );
        let stale_ground = make_ground(position_time - 1, 0x100000);
        let exact_expiry = position_time
            .checked_add(drop_after)
            .expect("expiry time remains in epoch");
        let after_expiry = exact_expiry
            .checked_add(1)
            .expect("post-expiry time remains in epoch");
        let frames = vec![
            make_frame(1, 1, position_time, None, &grounds),
            make_frame(1, 2, position_time, None, &[position]),
            make_frame(2, 3, position_time + 1, Some(3), &[stale_ground]),
            make_frame(
                1,
                4,
                position_time + half_life,
                None,
                &[position_before_expiry],
            ),
            make_frame(
                1,
                5,
                position_time + half_life + 1,
                None,
                &[make_ground(position_time + half_life + 1, candidate)],
            ),
            make_frame(
                1,
                6,
                exact_expiry,
                None,
                &[make_ground(exact_expiry, candidate)],
            ),
            make_frame(
                1,
                7,
                after_expiry,
                None,
                &[make_ground(after_expiry, candidate)],
            ),
        ];
        let decoded_bytes = frames
            .iter()
            .map(|frame| u64::try_from(frame.payload.len()).expect("fixture bytes fit"))
            .sum::<u64>();
        let got = adapt_recorded_frames(
            &frames,
            RecordingCounts {
                total_frames: u64::try_from(frames.len()).expect("frame count fits"),
                total_bytes: decoded_bytes,
                total_decoded_bytes: decoded_bytes,
                ..RecordingCounts::default()
            },
            DEVELOPMENT_RECORDING_BUDGET.max_rows,
            *b"ZAU1",
        )
        .expect("bounded source evidence reaches the runtime consumer");

        assert_eq!(
            got.counts.output_capacity_refusals, 0,
            "capacity quarantine provenance: {:?}",
            got.quarantine
        );
        assert!(
            got.quarantine.is_empty(),
            "no importer phase ledger may refuse a candidate"
        );
        let emitted_grounds = got
            .events
            .iter()
            .filter(|event| event.kind == EventKind::Ground)
            .collect::<Vec<_>>();
        assert_eq!(emitted_grounds.len(), LEGACY_PROFILE_TRACKS + 4);
        assert_eq!(
            emitted_grounds
                .iter()
                .filter(|event| event.identity.aircraft_address == candidate)
                .map(|event| event.source_ns)
                .collect::<Vec<_>>(),
            vec![position_time + half_life + 1, exact_expiry, after_expiry]
        );
        assert_eq!(
            got.events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::Position { .. }))
                .count(),
            2
        );
        assert!(got.events.iter().any(|event| {
            event.identity.aircraft_address == 0x100000
                && event.source_ns == position_before_expiry.time_ns
                && matches!(event.kind, EventKind::Position { .. })
        }));
        assert!(got.events.iter().any(|event| {
            event.identity.aircraft_address == 0x100000
                && matches!(event.kind, EventKind::Position { .. })
        }));
    }

    // Mutation killed: restore the importer-side phase mirror's fixed table and it refuses both
    // newly observed aircraft after unrelated Ground rows fill that table.
    // REQ: OA-RPL-037
    #[test]
    fn imported_positions_after_unmatched_ground_rows_reach_runtime_ca() {
        let scenario = test_support::raw_ground_scenario(0).expect("bounded shared phase fixture");
        let base = scenario.cutoffs[0];
        let pair = scenario.pair;
        let initial_frames = scenario
            .frames
            .get(..4)
            .expect("shared fixture has its four admission frames");
        let imported = adapt_phase_fixture(initial_frames);
        assert_eq!(
            imported
                .events
                .iter()
                .filter(|event| event.kind == EventKind::Ground)
                .count(),
            scenario.ground_rows
        );
        assert_eq!(
            imported
                .events
                .iter()
                .filter(|event| matches!(event.kind, EventKind::Position { .. }))
                .count(),
            6
        );

        let (replay, source_only_receipts, refused_receipts) =
            replay_adapted_events(&imported.events);
        assert!(refused_receipts.is_empty());
        assert!(source_only_receipts.contains(&base));
        assert!(!replay.iter().any(|frame| frame.input.receipt_ns == base));
        assert!(replay.last().is_some_and(|frame| {
            frame
                .surveillance
                .ca_open
                .iter()
                .any(|alert| (alert.addr_a, alert.addr_b) == (pair[0], pair[1]))
        }));
    }

    // Mutation killed: an over-capacity POS receipt is silently erased during import instead of
    // being refused atomically by the runtime, suppressing the later GroundUnknown clear.
    // REQ: OA-RPL-037
    #[test]
    fn imported_refused_position_cutoff_does_not_hide_later_ground_unknown_ca_clear() {
        let scenario = test_support::raw_ground_scenario(1).expect("bounded OAF2 phase fixture");
        let pair = scenario.pair;
        let pair_receipt = scenario.cutoffs[2];
        let blocked_receipt = scenario.blocked_receipt;
        let ground_time = scenario.ground_receipt;
        let clear_receipt = scenario.clear_receipt;
        let imported = adapt_phase_fixture(&scenario.frames);
        assert_eq!(
            imported
                .events
                .iter()
                .filter(|event| event.receipt_ns == blocked_receipt)
                .count(),
            crate::session::MAX_EVENTS_PER_RECEIPT + 1
        );
        assert!(imported.events.iter().any(|event| {
            event.receipt_ns == clear_receipt
                && event.identity.aircraft_address == pair[0]
                && event.kind == EventKind::GroundUnknown
        }));

        let (replay, _source_only_receipts, refused_receipts) =
            replay_adapted_events(&imported.events);
        assert!(replay.iter().any(|frame| {
            frame.input.receipt_ns == pair_receipt
                && frame
                    .surveillance
                    .ca_open
                    .iter()
                    .any(|alert| (alert.addr_a, alert.addr_b) == (pair[0], pair[1]))
        }));
        let after_ground = replay
            .iter()
            .find(|frame| frame.input.receipt_ns == ground_time)
            .expect("the admitted Ground cutoff reaches runtime");
        assert!(after_ground
            .surveillance
            .ca_open
            .iter()
            .all(|alert| { (alert.addr_a, alert.addr_b) != (pair[0], pair[1]) }));
        assert!(refused_receipts.iter().any(|(receipt_ns, error)| {
            *receipt_ns == blocked_receipt && error.contains("ReceiptGroupFull")
        }));
        assert!(refused_receipts
            .iter()
            .all(|(receipt_ns, _)| *receipt_ns == blocked_receipt));
        assert!(replay.iter().any(|frame| {
            frame.input.receipt_ns == clear_receipt
                && frame
                    .surveillance
                    .ca_open
                    .iter()
                    .any(|alert| (alert.addr_a, alert.addr_b) == (pair[0], pair[1]))
        }));
    }

    // Kills bypassing the source-time sealed-window check for OAF2 GROUND publication.
    // REQ: OA-RPL-037
    #[test]
    fn sealed_oaf2_ground_source_is_quarantined() {
        let sealed = oa_sealed::Sealed::production()
            .windows()
            .first()
            .expect("production sealed interval");
        let source_ns = sealed.from_ns + 1;
        let receipt_ns = sealed.to_ns + 1_000_000_000;
        let source = oa_adsb::Row {
            flags: F_GROUND,
            baro_alt_ft: NONE_I32,
            gs_dkt: 100,
            ..test_support::valid_adsb_row(source_ns, 0xABCDEF, 0, 0)
        };
        let frame = test_support::adsb_frame(2, 0, 1, receipt_ns, Some(1), 0, &[source])
            .expect("sealed ground row encodes");

        let adapted = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len())
                    .expect("fixture payload length fits"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("sealed source row is rejected without refusing the unsealed frame");

        assert!(adapted.events.is_empty());
        assert_eq!(adapted.counts.cutoff_sealed_receipt_refused, 1);
        assert_eq!(adapted.counts.cutoff_sealed_issue_refused, 0);
        assert_eq!(adapted.quarantine.len(), 1);
    }

    // Kills using only the older row's issue cutoff instead of the later frame-header cutoff.
    // REQ: OA-RPL-037
    #[test]
    fn oaf1_issue_receipt_covers_older_and_after_header_rows() {
        let header_ns = 1_893_456_780_250_100_000i64;
        let older_position = test_support::valid_adsb_row(
            header_ns - 1_250_100_000,
            0x123456,
            419_000_000,
            -873_000_000,
        );
        let later_ground = oa_adsb::Row {
            flags: F_GROUND,
            baro_alt_ft: NONE_I32,
            gs_dkt: 100,
            ..test_support::valid_adsb_row(header_ns + 200_000_000, 0xABCDEF, 0, 0)
        };
        let frame =
            test_support::adsb_frame(1, 0, 1, header_ns, None, 0, &[older_position, later_ground])
                .expect("two source rows encode");
        let adapted = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len()).expect("payload length"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("row issue cutoffs cover the original frame clock");

        let expected_cutoff = header_ns - header_ns % 1_000_000_000 + 1_000_000_000;
        assert_eq!(adapted.events.len(), 2);
        assert_eq!(adapted.events[0].source_ns, older_position.time_ns);
        assert_eq!(adapted.events[0].input_receipt_ns, header_ns);
        assert_eq!(adapted.events[0].receipt_ns, expected_cutoff);
        assert_eq!(adapted.events[1].source_ns, later_ground.time_ns);
        assert_eq!(adapted.events[1].input_receipt_ns, later_ground.time_ns);
        assert_eq!(adapted.events[1].receipt_ns, expected_cutoff);
        assert!(adapted
            .provenance
            .iter()
            .all(|origin| origin.input_receipt_ns == header_ns));

        let serialized = serialize_recorded_events(&adapted.events)
            .expect("older POS and after-header GROUND rows serialize");
        let reparsed = serialized
            .lines()
            .skip(1)
            .map(crate::input::parse_event_line)
            .collect::<Result<Vec<_>, _>>()
            .expect("older POS and after-header GROUND rows parse");
        assert_eq!(reparsed, adapted.events);
    }

    // Kills publishing all POS rows before equal-time GROUND rows, regardless of source ordinal.
    // REQ: OA-RPL-037
    #[test]
    fn oaf2_equal_time_ground_and_position_follow_source_ordinal() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let receipt_ns = source_ns + 500_000_000;
        for ground_first in [true, false] {
            let position =
                test_support::valid_adsb_row(source_ns, 0x123456, 419_000_000, -873_000_000);
            let ground = oa_adsb::Row {
                flags: F_GROUND,
                baro_alt_ft: NONE_I32,
                gs_dkt: 100,
                ..test_support::valid_adsb_row(source_ns, 0xABCDEF, 0, 0)
            };
            let ordered_rows = if ground_first {
                [ground, position]
            } else {
                [position, ground]
            };
            let frame = test_support::adsb_frame(2, 0, 1, receipt_ns, Some(1), 0, &ordered_rows)
                .expect("two source rows encode");
            let adapted = adapt_recorded_frames(
                core::slice::from_ref(&frame),
                RecordingCounts {
                    total_decoded_bytes: u64::try_from(frame.payload.len())
                        .expect("payload length"),
                    ..RecordingCounts::default()
                },
                4,
                *b"ZAU1",
            )
            .expect("OAF2 rows adapt");

            assert_eq!(adapted.events.len(), 2);
            assert_eq!(
                adapted
                    .provenance
                    .iter()
                    .map(|origin| origin.emitted_item_ordinal)
                    .collect::<Vec<_>>(),
                vec![0, 1]
            );
            assert_eq!(
                adapted
                    .events
                    .iter()
                    .map(|event| event.sequence)
                    .collect::<Vec<_>>(),
                vec![0, 1]
            );
            assert_eq!(
                matches!(adapted.events[0].kind, EventKind::Ground),
                ground_first
            );
            assert_eq!(
                matches!(adapted.events[1].kind, EventKind::Ground),
                !ground_first
            );

            let mut cursor = crate::session::session_cursor_new();
            for event in adapted.events.iter().copied() {
                assert!(crate::session::push_event(&mut cursor, event)
                    .expect("ordered normalized event is admitted")
                    .is_none());
            }
            let batch = crate::session::flush_receipt_group(&mut cursor)
                .expect("ordered receipt group closes")
                .expect("two events form a receipt group");
            assert_eq!(
                batch
                    .events
                    .iter()
                    .map(|event| event.sequence)
                    .collect::<Vec<_>>(),
                vec![0, 1]
            );
            assert_eq!(
                matches!(batch.events[0].kind, EventKind::Ground),
                ground_first
            );
        }
    }

    // Kills a geometry-based provenance rejoin that substitutes stale ordinal 0 for fresh ordinal 2.
    // REQ: OA-RPL-037
    #[test]
    fn oaf2_duplicate_geometry_keeps_the_exact_quality_survivor_ordinal() {
        let source_ns = 1_893_456_780_000_000_000i64;
        let mut stale =
            test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
        stale.flags |= F_STALE;
        stale.callsign = *b"STALE001";
        let mut ground =
            test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
        ground.flags |= F_GROUND;
        ground.baro_alt_ft = NONE_I32;
        ground.gs_dkt = 100;
        let mut good = test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
        good.callsign = *b"GOOD0001";
        let rows = [stale, ground, good];
        let receipt_ns = source_ns + 500_000_000;
        let frame = test_support::adsb_frame(2, 0, 7, receipt_ns, Some(7), 0, &rows)
            .expect("three rows encode");

        let adapted = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len()).expect("payload bytes"),
                ..RecordingCounts::default()
            },
            4,
            *b"ZAU1",
        )
        .expect("the fresh duplicate publishes after the exact ground row");

        // Stale rows are admitted now: all three rows publish, and the exact survivor ordinal is
        // still the one of the row each event came from.
        assert_eq!(adapted.events.len(), 3);
        assert_eq!(
            adapted
                .events
                .iter()
                .filter(|event| event.kind == EventKind::Ground)
                .count(),
            1
        );
        let good_index = adapted
            .events
            .iter()
            .position(|event| {
                matches!(
                    event.kind,
                    EventKind::Position { track_callsign: Some(callsign), .. }
                        if callsign == *b"GOOD0001"
                )
            })
            .expect("the fresh duplicate publishes its own callsign");
        assert_eq!(adapted.provenance[good_index].emitted_item_ordinal, 2);
        assert_eq!(
            adapted.counts.adsb_quality_removed[oa_track::adsb::REM_STALE],
            0
        );
    }

    #[test]
    fn adsb_rows_with_mixed_aircraft_times_keep_receipt_order_and_source_ordinals() {
        let base_ns = 1_893_456_780_000_000_000i64;
        let reports = [
            oa_adsb::Row {
                callsign: *b"LATE123 ",
                ..test_support::valid_adsb_row(
                    base_ns + 900_000_000,
                    0xABCDEF,
                    419_000_000,
                    -873_000_000,
                )
            },
            oa_adsb::Row {
                callsign: *b"EARLY12 ",
                baro_alt_ft: 34_000,
                gs_dkt: 4_300,
                track_ddeg: 1_000,
                ..test_support::valid_adsb_row(
                    base_ns + 100_000_000,
                    0x123456,
                    420_000_000,
                    -872_000_000,
                )
            },
        ];
        let frame = test_support::adsb_frame(1, 0, 0, base_ns + 900_000_000, None, 0, &reports)
            .expect("synthetic ADS-B rows encode");
        let got = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len()).unwrap(),
                ..RecordingCounts::default()
            },
            8,
            *b"ZAU1",
        )
        .unwrap();

        assert_eq!(
            got.events
                .iter()
                .map(|event| event.source_ns)
                .collect::<Vec<_>>(),
            vec![base_ns + 900_000_000, base_ns + 100_000_000],
            "adapter counters: {:?}",
            got.counts
        );
        assert_eq!(
            got.provenance
                .iter()
                .map(|origin| origin.emitted_item_ordinal)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
        assert_eq!(
            got.events
                .iter()
                .zip(&got.provenance)
                .map(|(event, origin)| (event.source_ns, origin.emitted_item_ordinal))
                .collect::<Vec<_>>(),
            vec![(base_ns + 900_000_000, 0), (base_ns + 100_000_000, 1)]
        );
        assert_eq!(got.counts.adsb_source_time_regressions, 1);
        assert_eq!(got.counts.adsb_rows_order_refused, 0);
        assert_eq!(got.counts.invalid_position_rows, 0);
        assert_eq!(got.counts.events_emitted, 2);
        let EventKind::Position {
            track_callsign: early_callsign,
            ..
        } = got.events[1].kind
        else {
            panic!("ADS-B adapter emitted a non-position event");
        };
        let EventKind::Position {
            track_callsign: late_callsign,
            ..
        } = got.events[0].kind
        else {
            panic!("ADS-B adapter emitted a non-position event");
        };
        assert_eq!(early_callsign, Some(*b"EARLY12\0"));
        assert_eq!(late_callsign, Some(*b"LATE123\0"));
        let serialized = serialize_recorded_events(&got.events).unwrap();
        let reparsed = serialized
            .split_terminator('\n')
            .skip(1)
            .map(crate::input::parse_event_line)
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(reparsed, got.events);
        assert!(got.quarantine.is_empty());
    }

    #[test]
    fn adsb_frame_first_report_time_does_not_reject_later_rows() {
        let base_ns = 1_893_456_780_000_000_000i64;
        let reports = [
            (base_ns + 950_000_000, 0xABCDEF, 419_000_000),
            (base_ns + 1_050_000_000, 0x123456, 420_000_000),
        ]
        .map(|(time_ns, icao, lat_e7)| {
            test_support::valid_adsb_row(time_ns, icao, lat_e7, -873_000_000)
        });
        let frame = test_support::adsb_frame(1, 0, 0, base_ns + 950_000_000, None, 0, &reports)
            .expect("synthetic ADS-B rows encode");
        let got = adapt_recorded_frames(
            core::slice::from_ref(&frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len()).unwrap(),
                ..RecordingCounts::default()
            },
            8,
            *b"ZAU1",
        )
        .unwrap();

        assert_eq!(
            got.events
                .iter()
                .map(|event| (event.source_ns, event.receipt_ns))
                .collect::<Vec<_>>(),
            vec![
                (base_ns + 950_000_000, base_ns + 1_000_000_000),
                (base_ns + 1_050_000_000, base_ns + 2_000_000_000)
            ],
            "adapter counters: {:?}",
            got.counts
        );
        assert_eq!(got.counts.source_after_receipt, 1);
        assert_eq!(got.counts.invalid_position_rows, 0);
        assert_eq!(got.counts.events_emitted, 2);
        assert!(got.quarantine.is_empty());

        let live_frame = RecordedFrame {
            mono_ns: Some(1),
            ..frame.clone()
        };
        let live = adapt_recorded_frames(
            core::slice::from_ref(&live_frame),
            RecordingCounts {
                total_decoded_bytes: u64::try_from(live_frame.payload.len()).unwrap(),
                ..RecordingCounts::default()
            },
            8,
            *b"ZAU1",
        )
        .unwrap();
        // The second row is 100 ms ahead of the receipt, inside the 2 s bound, so it is admitted.
        assert_eq!(live.events.len(), 2);
        assert_eq!(live.counts.source_after_receipt, 1);
        assert_eq!(live.counts.invalid_position_rows, 0);
        assert_eq!(live.counts.events_emitted, 2);
    }

    // REQ: OA-MIG-415
    #[test]
    fn future_oaf2_quality_is_refused_before_cache_and_keeps_later_prefix_equivalent() {
        let base_ns = 1_893_456_780_000_000_000i64;
        let future = oa_adsb::Row {
            nac_p: 8,
            // 2.5 s after the 0.5 s receipt: past the 2 s bound, so the row is refused.
            ..test_support::valid_adsb_row(
                base_ns + 3_000_000_000,
                0xABCDEF,
                419_000_000,
                -873_000_000,
            )
        };
        let earlier = oa_adsb::Row {
            time_ns: base_ns + 1_000_000_000,
            nac_p: 9,
            ..future
        };
        let mut carried = oa_adsb::Row {
            time_ns: base_ns + 1_100_000_000,
            ..earlier
        };
        carried.nac_p = oa_adsb::NONE_U8;
        carried.nic = oa_adsb::NONE_U8;
        carried.sil = oa_adsb::NONE_U8;
        carried.version = oa_adsb::NONE_U8;
        carried.nac_v = oa_adsb::NONE_U8;
        let make_frame = |sequence, receipt_ns, mono_ns, row: oa_adsb::Row| {
            test_support::adsb_frame(
                2,
                0,
                sequence,
                receipt_ns,
                Some(mono_ns),
                sequence * 128,
                &[row],
            )
            .expect("synthetic OAF2 row encodes")
        };
        let future_frame = make_frame(1, base_ns + 500_000_000, 1, future);
        let earlier_frame = make_frame(2, base_ns + 1_000_000_000, 2, earlier);
        let carried_frame = make_frame(3, base_ns + 1_100_000_000, 3, carried);
        let adapt = |frames: &[RecordedFrame], cache: &mut oa_track::adsb::AdsbQualityCache| {
            let bytes = frames
                .iter()
                .map(|frame| u64::try_from(frame.payload.len()).expect("fixture bytes fit"))
                .sum::<u64>();
            adapt_recorded_frames_with_sequence_starts_and_quality(
                frames,
                RecordingCounts {
                    total_frames: u64::try_from(frames.len()).expect("fixture frames fit"),
                    total_bytes: bytes,
                    total_decoded_bytes: bytes,
                    ..RecordingCounts::default()
                },
                8,
                *b"ZAU1",
                [0, 0],
                cache,
            )
            .expect("synthetic OAF2 frames adapt")
        };
        let prefix_frames = [earlier_frame.clone(), carried_frame.clone()];
        let suffix_frames = [future_frame, earlier_frame, carried_frame];
        let mut prefix_cache = oa_track::adsb::AdsbQualityCache::new(4);
        let mut suffix_cache = oa_track::adsb::AdsbQualityCache::new(4);
        let prefix = adapt(&prefix_frames, &mut prefix_cache);
        let suffix = adapt(&suffix_frames, &mut suffix_cache);

        // Mutation killed: let a quarantined future OAF2 row update carried quality state.
        assert_eq!(suffix.events, prefix.events);
        assert_eq!(suffix.provenance, prefix.provenance);
        assert_eq!(suffix_cache.len(), prefix_cache.len());
        assert_eq!(suffix_cache.len(), 1);
        assert_eq!(suffix.counts.source_after_receipt, 1);
        assert_eq!(suffix.counts.invalid_position_rows, 1);
        assert_eq!(suffix.quarantine.len(), 1);
        assert_eq!(suffix.counts.adsb_rows_order_refused, 0);
        assert_eq!(
            suffix.counts.adsb_quality_removed,
            prefix.counts.adsb_quality_removed
        );
        assert_eq!(
            suffix.quarantine[0].event.reasons,
            ReasonFlags(REASON_INPUT_INVALID)
        );
    }

    fn event(source: SourceKind, sequence: u64) -> NormalizedEvent {
        let kind = match source {
            SourceKind::Surveillance => EventKind::Position {
                latitude_e7: 1,
                longitude_e7: 2,
                altitude_ft: Some(10_000),
                east_mmps: 3,
                north_mmps: 4,
                vertical_rate_fpm: None,
                track_callsign: None,
                accuracy: crate::input::PositionAccuracy::FIXED_10M,
                squawk: None,
            },
            SourceKind::Flight => EventKind::Flight(crate::input::FlightOperation::SetOwner {
                unit: *b"SECTOR1\0",
            }),
            _ => unreachable!(),
        };
        NormalizedEvent {
            receipt_ns: 2_000_000_000,
            input_receipt_ns: 2_000_000_000,
            source_ns: 1_000_000_000,
            sequence,
            source_message_id: None,
            source,
            identity: Identity {
                flight_gufi: 1,
                aircraft_address: 0x123456,
            },
            centre: *b"ZAU1",
            kind,
        }
    }

    fn provenance(source: RecordingSource, receipt_ns: i64, ordinal: u32) -> EventProvenance {
        EventProvenance {
            source,
            stream_index: 0,
            frame_sequence: ordinal as u64,
            input_receipt_ns: receipt_ns,
            jms_timestamp_ms: 0,
            mono_ns: None,
            oaf_flags: 0,
            frame_byte_offset: u64::from(ordinal) * 100,
            skipped_before: 0,
            emitted_item_ordinal: ordinal,
            native_flags: 0,
            native_source: [0; 2],
        }
    }

    #[test]
    fn receipt_cutoff_ceil_preserves_boundaries_and_refuses_negative_sealed_and_overflow() {
        assert_eq!(issue_cutoff(1_000_000_000), Ok(1_000_000_000));
        assert_eq!(issue_cutoff(1_000_000_001), Ok(2_000_000_000));
        assert_eq!(issue_cutoff(-1), Err(CutoffRefusal::Negative));
        assert_eq!(issue_cutoff(0), Err(CutoffRefusal::Zero));
        assert_eq!(issue_cutoff(i64::MAX), Err(CutoffRefusal::Overflow));
        let window = oa_sealed::Sealed::production()
            .windows()
            .first()
            .expect("production sealed window");
        assert_eq!(
            issue_cutoff(window.from_ns),
            Err(CutoffRefusal::SealedReceipt)
        );
        assert_eq!(
            issue_cutoff(window.from_ns - 1),
            Err(CutoffRefusal::SealedCutoff)
        );
    }

    #[test]
    fn adapter_counts_each_cutoff_refusal_reason_from_headers() {
        let sealed = oa_sealed::Sealed::production()
            .windows()
            .first()
            .expect("production sealed window");
        let receipts = [-1, 0, sealed.from_ns - 1, sealed.from_ns, i64::MAX];
        let frames = receipts
            .iter()
            .enumerate()
            .map(|(index, receipt_ns)| RecordedFrame {
                source: RecordingSource::Adsb,
                stream_index: 0,
                receipt_ns: *receipt_ns,
                sequence: index as u64,
                jms_timestamp_ms: 0,
                mono_ns: None,
                oaf_flags: 0,
                byte_offset: index as u64 * 40,
                skipped_before: 0,
                kind: oa_feed::Kind::Message,
                payload: b"bad".to_vec(),
            })
            .collect::<Vec<_>>();
        let counts = RecordingCounts {
            total_decoded_bytes: 15,
            ..RecordingCounts::default()
        };
        let got = adapt_recorded_frames(&frames, counts, 8, *b"ZAU1").unwrap();
        assert_eq!(got.counts.cutoff_negative_refused, 1);
        assert_eq!(got.counts.cutoff_zero_refused, 1);
        assert_eq!(got.counts.cutoff_sealed_issue_refused, 1);
        assert_eq!(got.counts.cutoff_sealed_receipt_refused, 1);
        assert_eq!(got.counts.cutoff_overflow_refused, 1);
        assert_eq!(got.counts.adsb_payload_refused, 0);
    }

    #[test]
    fn coalesced_cutoff_sorts_category_then_original_receipt_with_provenance_attached() {
        let mut output = RecordedAdaptation {
            events: vec![
                event(SourceKind::Flight, 2),
                event(SourceKind::Flight, 1),
                event(SourceKind::Surveillance, 0),
            ],
            provenance: vec![
                provenance(RecordingSource::Sfdps, 1_900_000_000, 2),
                provenance(RecordingSource::Sfdps, 1_100_000_000, 1),
                provenance(RecordingSource::Adsb, 1_999_999_999, 0),
            ],
            counts: zero_recorded_adapter_counts(),
            recording: RecordingCounts::default(),
            quarantine: Vec::new(),
            quarantine_stats: zero_quarantine_stats(),
        };
        sort_and_validate_receipt_groups(&mut output).unwrap();
        assert_eq!(
            output
                .events
                .iter()
                .map(|e| (e.receipt_ns, e.source, e.sequence))
                .collect::<Vec<_>>(),
            vec![
                (2_000_000_000, SourceKind::Surveillance, 0),
                (2_000_000_000, SourceKind::Flight, 1),
                (2_000_000_000, SourceKind::Flight, 2)
            ]
        );
        assert_eq!(
            output
                .provenance
                .iter()
                .map(|p| p.input_receipt_ns)
                .collect::<Vec<_>>(),
            vec![1_999_999_999, 1_100_000_000, 1_900_000_000]
        );
    }

    // Mutation killed: importer-side size refusal discards safety items before runtime can
    // classify the whole cutoff against live state.
    // REQ: OA-RPL-037
    #[test]
    fn importer_transports_oversized_cutoff_for_single_runtime_classification() {
        let mut output = RecordedAdaptation {
            events: Vec::new(),
            provenance: Vec::new(),
            counts: zero_recorded_adapter_counts(),
            recording: RecordingCounts::default(),
            quarantine: Vec::new(),
            quarantine_stats: zero_quarantine_stats(),
        };
        for index in 0..=crate::session::MAX_EVENTS_PER_RECEIPT {
            output
                .events
                .push(event(SourceKind::Surveillance, index as u64));
            output.provenance.push(provenance(
                RecordingSource::Adsb,
                1_000_000_001,
                index as u32,
            ));
        }
        sort_and_validate_receipt_groups(&mut output).unwrap();
        let expected_count = crate::session::MAX_EVENTS_PER_RECEIPT + 1;
        assert_eq!(output.events.len(), expected_count);
        // One receipt group, so the gap rule refuses nothing: the oversized group is transported.
        assert_eq!(output.counts.receipt_gap_groups_refused, 0);
        assert_eq!(output.counts.receipt_gap_events_refused, 0);
        assert_eq!(output.counts.events_emitted, expected_count as u64);
    }

    #[test]
    fn runtime_gap_over_sixty_seconds_refuses_the_later_complete_group() {
        let mut first = event(SourceKind::Surveillance, 1);
        first.receipt_ns = 1_000_000_000;
        let mut later = event(SourceKind::Surveillance, 2);
        later.receipt_ns = 62_000_000_000;
        let mut output = RecordedAdaptation {
            events: vec![later, first],
            provenance: vec![
                provenance(RecordingSource::Adsb, 62_000_000_000, 2),
                provenance(RecordingSource::Adsb, 1_000_000_000, 1),
            ],
            counts: zero_recorded_adapter_counts(),
            recording: RecordingCounts::default(),
            quarantine: Vec::new(),
            quarantine_stats: zero_quarantine_stats(),
        };
        sort_and_validate_receipt_groups(&mut output).unwrap();
        assert_eq!(
            output
                .events
                .iter()
                .map(|e| (e.receipt_ns, e.sequence))
                .collect::<Vec<_>>(),
            vec![(1_000_000_000, 1)]
        );
        assert_eq!(output.counts.receipt_gap_groups_refused, 1);
        assert_eq!(output.counts.receipt_gap_events_refused, 1);
    }

    #[test]
    fn fixm_timestamp_guard_refuses_only_nonzero_submillisecond_precision() {
        let mut parser = Parser::new(XmlLimits::default()).unwrap();
        let finer = b"<flight timestamp=\"2020-01-01T00:00:00.1234Z\"/>";
        let doc = parser.parse(finer).unwrap();
        assert!(has_submillisecond_flight_timestamp(&doc, finer));
        let exact = b"<flight timestamp=\"2020-01-01T00:00:00.123000Z\"/>";
        let doc = parser.parse(exact).unwrap();
        assert!(!has_submillisecond_flight_timestamp(&doc, exact));
        let entity = b"<flight timestamp=\"2020-01-01T00:00:00.123&#52;Z\"/>";
        let doc = parser.parse(entity).unwrap();
        assert!(has_submillisecond_flight_timestamp(&doc, entity));
    }

    // Derivation: one airborne row per case through the whole importer. A valid code reaches the
    // position event as its 12-bit value and is not counted; an absent one is `None` and not
    // counted; an invalid one is `None` and counted once in `adsb_squawk_invalid`.
    // REQ: OA-REG-025, OA-ADSB-176
    #[test]
    fn an_adsb_row_squawk_reaches_the_position_event_and_an_invalid_one_is_counted() {
        let source_ns = 1_893_456_780_000_000_000i64;
        for (raw, expected, invalid) in [
            (7700u16, Some(4032u16), 0u64),
            (7777, Some(4095), 0),
            (0, Some(0), 0),
            (NONE_U16, None, 0),
            (7778, None, 1),
            (7708, None, 1),
            (9999, None, 1),
        ] {
            let mut row =
                test_support::valid_adsb_row(source_ns, 0xABCDEF, 419_000_000, -873_000_000);
            row.squawk = raw;
            let frame = test_support::adsb_frame(1, 0, 1, source_ns, None, 0, &[row])
                .expect("source row encodes");
            let counts = RecordingCounts {
                total_decoded_bytes: u64::try_from(frame.payload.len())
                    .expect("fixture payload length fits"),
                ..RecordingCounts::default()
            };
            let adapted = adapt_recorded_frames(core::slice::from_ref(&frame), counts, 4, *b"ZAU1")
                .expect("row is adapted");
            let Some(EventKind::Position { squawk, .. }) = adapted.events.first().map(|e| e.kind)
            else {
                panic!("the row is admitted as a position");
            };
            assert_eq!(squawk, expected, "{raw}");
            assert_eq!(adapted.counts.adsb_squawk_invalid, invalid, "{raw}");
            let text = serialize_recorded_events(&adapted.events).expect("serializes");
            assert_eq!(text.contains("\tSQUAWK\t"), expected.is_some(), "{raw}");
        }
    }

    fn event_at(source: SourceKind, receipt_ns: i64, sequence: u64) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns: receipt_ns,
            ..event(source, sequence)
        }
    }

    fn adaptation_of(events: Vec<NormalizedEvent>, origin: RecordingSource) -> RecordedAdaptation {
        let provenance = events
            .iter()
            .enumerate()
            .map(|(index, event)| provenance(origin, event.receipt_ns, index as u32))
            .collect();
        RecordedAdaptation {
            events,
            provenance,
            counts: zero_recorded_adapter_counts(),
            recording: RecordingCounts::default(),
            quarantine: Vec::new(),
            quarantine_stats: zero_quarantine_stats(),
        }
    }

    // Derivation: groups at 1 s, 62 s, 63 s, 64 s. The 62 s group is 61 s after the last group
    // (over the 60 s limit) and is refused once. The 63 s group is 1 s after the 62 s group seen,
    // and the 64 s group 1 s after that: both are accepted. Measured from the last accepted group
    // (1 s), every later group would be 62 s or more away and refused to the end of the recording.
    // REQ: OA-REG-030
    #[test]
    fn traffic_after_one_outage_over_sixty_seconds_is_accepted_and_the_gap_is_counted_once() {
        let s = 1_000_000_000i64;
        let events = [(1, 1), (62, 2), (63, 3), (64, 4)]
            .map(|(second, sequence)| event_at(SourceKind::Surveillance, second * s, sequence))
            .to_vec();
        let mut output = adaptation_of(events, RecordingSource::Adsb);
        sort_and_validate_receipt_groups(&mut output).unwrap();
        assert_eq!(
            output
                .events
                .iter()
                .map(|e| (e.receipt_ns / s, e.sequence))
                .collect::<Vec<_>>(),
            vec![(1, 1), (63, 3), (64, 4)]
        );
        assert_eq!(output.counts.receipt_gap_groups_refused, 1);
        assert_eq!(output.counts.receipt_gap_events_refused, 1);
        assert_eq!(output.counts.events_emitted, 3);
    }

    // Derivation: gaps of 60 s - 1 ns and 60 s are within the limit (a gap is refused only when it
    // is more than 60 s); 60 s + 1 ns is refused. Each case is a first group at 1 s and a second
    // group the stated gap later, so the second is kept, kept, refused.
    // REQ: OA-REG-030
    #[test]
    fn the_receipt_gap_limit_is_inclusive_with_one_step_either_side() {
        let first = 1_000_000_000i64;
        for (gap, kept) in [
            (crate::surveillance::MAX_FRAME_GAP_NS - 1, 2usize),
            (crate::surveillance::MAX_FRAME_GAP_NS, 2),
            (crate::surveillance::MAX_FRAME_GAP_NS + 1, 1),
        ] {
            let events = vec![
                event_at(SourceKind::Surveillance, first, 1),
                event_at(SourceKind::Surveillance, first + gap, 2),
            ];
            let mut output = adaptation_of(events, RecordingSource::Adsb);
            sort_and_validate_receipt_groups(&mut output).unwrap();
            assert_eq!(output.events.len(), kept, "gap {gap}");
            assert_eq!(
                output.counts.receipt_gap_groups_refused,
                u64::from(kept == 1),
                "gap {gap}"
            );
        }
    }

    /// A plausible recording epoch (2030); the adapters refuse implausibly early source times.
    const TEST_EPOCH_NS: i64 = 1_893_456_000_000_000_000;

    fn capped_row_frame(rows: usize) -> (RecordedFrame, RecordingCounts) {
        let receipt_ns = TEST_EPOCH_NS + 100_000_000_000i64;
        let rows: Vec<oa_adsb::Row> = (0..rows)
            .map(|index| {
                test_support::valid_adsb_row(
                    receipt_ns - 500_000_000,
                    0x0A_0000 + index as u32,
                    419_000_000,
                    -873_000_000,
                )
            })
            .collect();
        let frame = test_support::adsb_frame(1, 0, 1, receipt_ns, None, 0, &rows).unwrap();
        let counts = RecordingCounts {
            total_decoded_bytes: u64::try_from(frame.payload.len()).unwrap(),
            ..RecordingCounts::default()
        };
        (frame, counts)
    }

    // Derivation: a cap of 3 events and one frame of 2, 3 and 4 distinct aircraft rows, each row
    // one event. 2 and 3 rows fit (under the cap and at it): nothing is refused and the import is
    // not incomplete. The 4th row is the one event over the cap: it is refused, counted once in
    // `output_capacity_refusals`, and the import is INCOMPLETE with that count.
    // REQ: OA-REG-031
    #[test]
    fn events_dropped_at_the_cap_make_the_import_incomplete_with_their_count() {
        for (rows, dropped) in [(2usize, 0u64), (3, 0), (4, 1)] {
            let (frame, counts) = capped_row_frame(rows);
            let got = adapt_recorded_frames(&[frame], counts, 3, *b"ZAU1").unwrap();
            assert_eq!(
                got.events.len() as u64,
                rows as u64 - dropped,
                "{rows} rows"
            );
            assert_eq!(got.counts.output_capacity_refusals, dropped, "{rows} rows");
            assert_eq!(got.counts.capacity_dropped(), dropped, "{rows} rows");
            let reasons = got.counts.incomplete_reasons();
            if dropped == 0 {
                assert!(reasons.is_empty(), "{rows} rows: {reasons:?}");
            } else {
                assert_eq!(reasons, vec!["capacity_dropped=1".to_owned()]);
            }
        }
    }

    // Derivation: a frame the cap leaves unprocessed (SFDPS frame after the output is full) counts
    // as a drop as well; `unprocessed_frames` 2 and `output_capacity_refusals` 3 give 5.
    // REQ: OA-REG-031
    #[test]
    fn frames_left_unprocessed_at_the_cap_count_as_dropped() {
        let mut counts = zero_recorded_adapter_counts();
        counts.unprocessed_frames = 2;
        counts.output_capacity_refusals = 3;
        assert_eq!(counts.capacity_dropped(), 5);
        assert_eq!(
            counts.incomplete_reasons(),
            vec!["capacity_dropped=5".to_owned()]
        );
    }

    // Derivation: the four receipt-group counters named an oversized or over-frame-capacity group
    // refused by the importer. The importer refuses neither (OA-RPL-037: an oversized cutoff is
    // transported for the runtime to classify; the runtime owns frame capacity), so they could
    // never be above 0 and are deleted; the gap counters are the receipt-group losses that exist.
    // The counts print by field name, so a deleted name is absent and the live ones are driven.
    // REQ: OA-REG-032
    #[test]
    fn receipt_group_counters_with_no_event_are_gone_and_the_live_ones_are_driven() {
        let text = format!("{:?}", zero_recorded_adapter_counts());
        for deleted in [
            "receipt_groups_over_capacity",
            "receipt_group_events_refused",
            "receipt_groups_over_frame_capacity",
            "receipt_frame_capacity_events_refused",
        ] {
            assert!(!text.contains(deleted), "{deleted} still exists");
        }
        let s = 1_000_000_000i64;
        let events = vec![
            event_at(SourceKind::Surveillance, s, 1),
            event_at(SourceKind::Surveillance, 70 * s, 2),
            event_at(SourceKind::Surveillance, 70 * s, 3),
        ];
        let mut output = adaptation_of(events, RecordingSource::Adsb);
        sort_and_validate_receipt_groups(&mut output).unwrap();
        assert_eq!(output.counts.receipt_gap_groups_refused, 1);
        assert_eq!(output.counts.receipt_gap_events_refused, 2);
    }

    // Derivation: a cache of capacity 1 holds aircraft A after its first frame (its row carries
    // NIC, NACp, SIL and version). Aircraft B arrives with the cache full, a NIC but no NACp, and
    // aircraft C with no quality fields at all. Each is a new aircraft the full cache cannot keep
    // state for, so each is counted once in `quality_cache_full` (2 in all; A is not counted).
    // Neither is dropped: both positions are events, evaluated on their own row without carry,
    // and both fail the 91.227 bar (NACp unknown) so both are flagged low quality. A is OK.
    // REQ: OA-REG-033
    #[test]
    fn a_new_aircraft_at_a_full_quality_cache_is_counted_and_tracked_low_quality() {
        let receipt = |second: i64| TEST_EPOCH_NS + second * 1_000_000_000;
        let row_a = test_support::valid_adsb_row(receipt(1), 0x0A_0001, 419_000_000, -873_000_000);
        let mut row_b =
            test_support::valid_adsb_row(receipt(2), 0x0A_0002, 419_100_000, -873_000_000);
        row_b.nac_p = oa_adsb::NONE_U8;
        let mut row_c =
            test_support::valid_adsb_row(receipt(3), 0x0A_0003, 419_200_000, -873_000_000);
        row_c.nic = oa_adsb::NONE_U8;
        row_c.nac_p = oa_adsb::NONE_U8;
        row_c.sil = oa_adsb::NONE_U8;
        row_c.version = oa_adsb::NONE_U8;
        let frames: Vec<RecordedFrame> = [row_a, row_b, row_c]
            .iter()
            .enumerate()
            .map(|(index, row)| {
                test_support::adsb_frame(
                    1,
                    0,
                    index as u64 + 1,
                    row.time_ns,
                    None,
                    index as u64 * 1_000,
                    core::slice::from_ref(row),
                )
                .unwrap()
            })
            .collect();
        let counts = RecordingCounts {
            total_decoded_bytes: frames.iter().map(|f| f.payload.len() as u64).sum(),
            total_frames: 3,
            ..RecordingCounts::default()
        };
        let mut cache = oa_track::adsb::AdsbQualityCache::new(1);
        let got = adapt_recorded_frames_with_sequence_starts_and_quality(
            &frames,
            counts,
            16,
            *b"ZAU1",
            [0, 0],
            &mut cache,
        )
        .unwrap();
        let low_quality = got
            .events
            .iter()
            .map(|event| match event.kind {
                EventKind::Position { accuracy, .. } => {
                    (event.identity.aircraft_address, accuracy.low_quality)
                }
                other => panic!("unexpected event {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            low_quality,
            vec![(0x0A_0001, false), (0x0A_0002, true), (0x0A_0003, true)]
        );
        assert_eq!(got.counts.quality_cache_full, 2);
        assert_eq!(got.counts.adsb_quality_removed, [0; 13]);
        assert_eq!(cache.len(), 1);
    }

    // Derivation: 4 ADS-B rows, each in its own frame, each a distinct aircraft, with source time
    // 3 s after receipt (over the 2 s tolerance: refused) for the first `late` of them. 0 late
    // rows: no count, 0.0%, OK. 1 late row of 4: counted once, 25.0%, OK. 2 of 4 (exactly half):
    // 50.0%, still OK. 3 of 4 (more than half): 75.0% and INCOMPLETE for the ADS-B feed. A feed
    // that carried no rows has the share `-` and is never INCOMPLETE.
    // REQ: OA-REG-034
    #[test]
    fn source_after_receipt_is_counted_per_feed_and_more_than_half_lost_is_incomplete() {
        for (late, share, incomplete) in [
            (0usize, "0/4\t0.0%", false),
            (1, "1/4\t25.0%", false),
            (2, "2/4\t50.0%", false),
            (3, "3/4\t75.0%", true),
        ] {
            let frames: Vec<RecordedFrame> = (0..4usize)
                .map(|index| {
                    let receipt = TEST_EPOCH_NS + (index as i64 + 10) * 1_000_000_000;
                    let ahead = if index < late { 3_000_000_000 } else { 0 };
                    let row = test_support::valid_adsb_row(
                        receipt + ahead,
                        0x0B_0000 + index as u32,
                        419_000_000,
                        -873_000_000,
                    );
                    test_support::adsb_frame(
                        1,
                        0,
                        index as u64 + 1,
                        receipt,
                        None,
                        index as u64 * 1_000,
                        &[row],
                    )
                    .unwrap()
                })
                .collect();
            let counts = RecordingCounts {
                total_decoded_bytes: frames.iter().map(|f| f.payload.len() as u64).sum(),
                total_frames: 4,
                ..RecordingCounts::default()
            };
            let got = adapt_recorded_frames(&frames, counts, 16, *b"ZAU1").unwrap();
            assert_eq!(got.counts.adsb_source_after_receipt, late as u64, "{late}");
            assert_eq!(got.counts.source_after_receipt, late as u64, "{late}");
            let [adsb, sfdps] = got.counts.feed_losses();
            assert_eq!(adsb.share_text(), share, "{late}");
            assert_eq!(adsb.incomplete(), incomplete, "{late}");
            // The SFDPS feed carried nothing.
            assert_eq!(sfdps.share_text(), "0/0\t-");
            assert!(!sfdps.incomplete());
            assert_eq!(
                got.counts.incomplete_reasons().is_empty(),
                !incomplete,
                "{late}"
            );
            assert!(adsb.report_lines("adsb").contains(if incomplete {
                "adsb_source_after_receipt_status\tINCOMPLETE"
            } else {
                "adsb_source_after_receipt_status\tOK"
            }));
        }
    }

    // Derivation: events of the surveillance feed at 1 s and 2 s, then at 70 s and 71 s. The 70 s
    // group is 68 s after the 2 s group seen (over 60 s), so it is refused and counted once; the
    // 71 s group is 1 s after it and is kept. The feed has no kept group from 2 s to 71 s: DOWN at
    // 2 s (its last data) and UP at 71 s (where data resumes), reason 2, then the 71 s position.
    // Surveillance sequences were 0, 1, (2 refused), 3; the DOWN and UP take 2 and 3 and the
    // later position moves up by the two inserted rows, to 5. The serialized rows parse back and
    // are accepted by the session in order. A 60 s gap (1 s then 61 s) has no outage.
    // REQ: OA-REG-035
    #[test]
    fn the_batch_importer_writes_feed_down_and_up_at_the_exact_times() {
        let s = 1_000_000_000i64;
        let rows_at = |seconds: &[i64]| {
            let frames: Vec<RecordedFrame> = seconds
                .iter()
                .enumerate()
                .map(|(index, second)| {
                    let row = test_support::valid_adsb_row(
                        TEST_EPOCH_NS + second * s,
                        0x0C_0000,
                        419_000_000 + index as i32 * 1_000,
                        -873_000_000,
                    );
                    test_support::adsb_frame(
                        1,
                        0,
                        index as u64 + 1,
                        TEST_EPOCH_NS + second * s,
                        None,
                        index as u64 * 1_000,
                        &[row],
                    )
                    .unwrap()
                })
                .collect();
            let counts = RecordingCounts {
                total_decoded_bytes: frames.iter().map(|f| f.payload.len() as u64).sum(),
                total_frames: seconds.len() as u64,
                ..RecordingCounts::default()
            };
            adapt_recorded_frames(&frames, counts, 16, *b"ZAU1").unwrap()
        };
        let got = rows_at(&[1, 2, 70, 71]);
        assert_eq!(got.counts.receipt_gap_groups_refused, 1);
        assert_eq!(got.counts.adsb_feed_outages, 1);
        assert_eq!(got.counts.sfdps_feed_outages, 0);
        let shape: Vec<(i64, u64, &str)> = got
            .events
            .iter()
            .map(|event| {
                let what = match event.kind {
                    EventKind::FeedState {
                        available: false,
                        reason,
                    } => {
                        assert_eq!(reason, crate::feed_gap::FEED_REASON_RECORDING_GAP);
                        "DOWN"
                    }
                    EventKind::FeedState {
                        available: true, ..
                    } => "UP",
                    _ => "POS",
                };
                ((event.receipt_ns - TEST_EPOCH_NS) / s, event.sequence, what)
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (1, 0, "POS"),
                (2, 1, "POS"),
                (2, 2, "DOWN"),
                (71, 3, "UP"),
                (71, 5, "POS"),
            ]
        );
        assert_eq!(got.provenance.len(), got.events.len());
        assert_eq!(got.counts.events_emitted, 5);
        let text = serialize_recorded_events(&got.events).unwrap();
        assert!(text.contains(
            "\tSURVEILLANCE\t00000000000000000000000000000000\t000000\tZAU1\tFEED\tDOWN\t2\n"
        ));
        let mut cursor = crate::session::session_cursor_new();
        for line in text.lines().skip(1) {
            let event = crate::input::parse_event_line(line).unwrap();
            crate::session::push_event(&mut cursor, event).unwrap();
        }
        // One step either side of the 60 s limit, at whole-second receipts.
        let at_limit = rows_at(&[1, 61]);
        assert_eq!(at_limit.counts.adsb_feed_outages, 0);
        assert_eq!(at_limit.events.len(), 2);
        let over_limit = rows_at(&[1, 62, 63]);
        assert_eq!(over_limit.counts.adsb_feed_outages, 1);
        assert_eq!(over_limit.events.len(), 4);
    }
}
