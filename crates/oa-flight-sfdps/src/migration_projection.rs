//! Typed facts from one decoded SFDPS row for offline migration adapters. Shell only.
//!
//! This module deliberately does not import or reproduce the M4 comparator. It preserves the
//! parser's per-field presence/error state, the source message clock, the recorder receive clock,
//! and existing H2 row identity so a reviewed caller can map supported facts without inventing
//! values or matching ordinals. Point-outs and alerts are not represented by `oa_fixm::Events`.

use crate::audit::RowIdentity;

/// Parser-level status for one typed source field. `Absent` is only source-row absence; it does
/// not mean an operational state is cleared. `Malformed` comes from the decoder error bitmap.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceFieldState {
    Absent = 1,
    Present = 2,
    Malformed = 3,
}

/// A field value paired with its actual decoder status. A7.2: offline source record, size guard
/// waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceField<T> {
    pub state: SourceFieldState,
    pub value: Option<T>,
}

/// An assigned altitude keeps its parsed form and all form-specific numeric/fix values without
/// interpreting the operational meaning of the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssignedAltitude {
    pub form: u8,
    pub value_ft: Option<i32>,
    pub block_above_ft: Option<i32>,
    pub block_below_ft: Option<i32>,
    pub fix_pre_ft: Option<i32>,
    pub fix_post_ft: Option<i32>,
    pub fix_point: Option<[u8; 12]>,
}

/// Interim altitude preserves explicit nil separately from an integer value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterimAltitude {
    pub is_nil: bool,
    pub value_ft: Option<i32>,
}

/// The typed facts exposed by one parser row. This record includes no inferred M4 business key;
/// `msg_seq` and `plan_seq` are source metadata only. A7.2: offline evidence row, size guard
/// waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SfdpsRowFacts<'a> {
    pub identity: RowIdentity,
    pub gufi: u128,
    /// Reporting-centre identity used to compare a status/plan snapshot with the matching OA view.
    pub centre: [u8; 4],
    pub source_time_ms: i64,
    pub observed_time_ms: i64,
    pub message_sequence: SourceField<u64>,
    pub plan_sequence: SourceField<u32>,
    pub handoff_event: SourceField<u8>,
    pub handoff_transferring: SourceField<[u8; 8]>,
    pub handoff_receiving: SourceField<[u8; 8]>,
    pub handoff_accepting: SourceField<[u8; 8]>,
    pub controlling_unit: SourceField<[u8; 8]>,
    pub flight_status: SourceField<u8>,
    pub flight_plan_id: SourceField<[u8; 12]>,
    pub callsign: SourceField<[u8; 8]>,
    pub departure: SourceField<[u8; 12]>,
    pub arrival: SourceField<[u8; 12]>,
    pub assigned_altitude: SourceField<AssignedAltitude>,
    pub interim_altitude: SourceField<InterimAltitude>,
    pub requested_altitude: SourceField<(u8, Option<i32>)>,
    pub route: SourceField<&'a str>,
}
