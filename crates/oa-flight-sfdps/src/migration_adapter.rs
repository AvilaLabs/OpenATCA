//! Development-only projection from validated SFDPS source facts to M4 normalized records.
//!
//! This shell adapter allocates nothing. It does not decode rows, compare sides, invent a business
//! key or ordinal, infer controller intent, or turn snapshots into amendments. A caller may supply a stable
//! event key only for an explicit source handoff event. Source snapshots of `controllingUnit` and
//! flight fields have `EventState::Unknown` and `KeyState::Missing`; they preserve evidence and
//! denominators but are not comparable as controller actions or flight-data amendment deltas.
//! The handoff phase field carries the parsed `oa_fixm::HANDOFF_*` code. Unit values retain the
//! parser's packed unit+sector bytes; a controller snapshot does not prove event-time ownership.
//! A directly constructed source fact is an observed handoff only if its phase value is present
//! and belongs to that closed `HANDOFF_*` vocabulary.
//! Point-outs and alerts are not present in the parser projection and produce no records.
//!
//! RULESET F1: Connor Avila approved the `oa-migration-shadow` workspace dependency on
//! 2026-11-26 for this bounded offline projection into its existing normalized schema. The
//! dependency is used only for plain record types; this module never invokes the comparator.

use oa_migration_shadow::{
    BusinessKey, EventState, Family, FieldState, FieldValue, KeyState, Observation, SourceIdentity,
    ValueKind,
};

pub const PROJECTION_VERSION: u16 = 1;
const MAX_FIELDS: usize = 6;
pub const SNAPSHOT_FIELD_FLIGHT_STATUS: u16 = 1;
pub const SNAPSHOT_FIELD_CALLSIGN: u16 = 3;
pub const SNAPSHOT_FIELD_DEPARTURE: u16 = 4;
pub const SNAPSHOT_FIELD_ARRIVAL: u16 = 5;
pub const SNAPSHOT_FIELD_ASSIGNED_ALTITUDE: u16 = 6;
pub const SNAPSHOT_FIELD_INTERIM_ALTITUDE: u16 = 7;
pub const SNAPSHOT_FIELD_REQUESTED_ALTITUDE: u16 = 8;

/// Caller-owned normalized record. The fixed field array bounds storage and remains available
/// with its provenance after projection. `operation_index` identifies a source-fact slot for
/// repeated FlightAmendment-family snapshots; it is diagnostic metadata only, never a match key.
// A7.2: offline projected observation, size guard waived.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectedObservation {
    pub source: SourceIdentity,
    pub key_state: KeyState,
    pub key: BusinessKey,
    pub source_time_ns: i64,
    pub observed_time_ns: i64,
    pub event_state: EventState,
    pub field_count: u8,
    pub fields: [FieldValue; MAX_FIELDS],
}

/// Empty non-evidence value for initializing a caller-owned projection buffer.
pub const fn empty_projected_observation() -> ProjectedObservation {
    ProjectedObservation {
        source: SourceIdentity {
            stream: 0,
            decoded_offset: 0,
            row: 0,
            operation_index: 0,
        },
        key_state: KeyState::Missing,
        key: BusinessKey {
            entity_key: [0; 32],
            family: Family::Handoff,
            ordinal: 0,
        },
        source_time_ns: 0,
        observed_time_ns: 0,
        event_state: EventState::Unknown,
        field_count: 0,
        fields: [EMPTY_FIELD; MAX_FIELDS],
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    OutputCapacity = 1,
    RowIdentityRange = 2,
    ClockOverflow = 3,
    KeyFamilyMismatch = 4,
    UnexpectedEventKey = 5,
}

const EMPTY_FIELD: FieldValue = FieldValue {
    id: 0,
    state: FieldState::Unknown,
    kind: ValueKind::None,
    integer: 0,
    bytes: [0; 32],
};

/// Borrow a normalized comparison view from one owned projected record. Invalid field count is
/// impossible through `project_row`, but checked here because the record is public plain data.
pub fn observation(record: &ProjectedObservation) -> Result<Observation<'_>, ProjectionError> {
    let count = usize::from(record.field_count);
    if count > MAX_FIELDS {
        return Err(ProjectionError::OutputCapacity);
    }
    let fields = record
        .fields
        .get(..count)
        .ok_or(ProjectionError::OutputCapacity)?;
    Ok(Observation {
        source: record.source,
        key_state: record.key_state,
        key: record.key,
        source_time_ns: Some(record.source_time_ns),
        observed_time_ns: Some(record.observed_time_ns),
        event_state: record.event_state,
        fields,
    })
}

/// The comparator's 32 bytes for an interim altitude: byte 0 is 1 for a nil (cleared) interim
/// and 0 for a value, bytes 1 to 4 the value in feet, little endian (zero for a nil). One
/// encoder for the migration adapter and the candidate projection, so a state and an event
/// carrying the same interim altitude give the same bytes.
pub(crate) fn interim_altitude_bytes(is_nil: bool, value_ft: Option<i32>) -> [u8; 32] {
    let mut bytes = [0; 32];
    if let Some(first) = bytes.first_mut() {
        *first = u8::from(is_nil);
    }
    if let (Some(value), Some(dst)) = (value_ft, bytes.get_mut(1..5)) {
        dst.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}
