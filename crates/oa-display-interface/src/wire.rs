//! Sizes of the wire format; `docs/interface/PRESENTATION_FRAME.md` is the authority.

use crate::text::TEXT_MAX;

/// The frame header, bytes.
pub const HEADER_LEN: usize = 128;
/// The section header, bytes: tag, flags, body length.
pub const SECTION_HEADER_LEN: usize = 8;
/// The record length prefix, bytes.
pub const RECORD_PREFIX_LEN: usize = 2;

pub const MAGIC: [u8; 4] = *b"OADF";
/// Where the frame digest sits in the header.
pub const DIGEST_AT: usize = 96;

/// Bytes of the fields of a record (without its prefix and, for the records with one, its text).
pub const TRACK_FIELDS: usize = 54;
pub const FLIGHT_FIELDS: usize = 97;
pub const ALERT_FIELDS: usize = 40;
pub const STATUS_FIELDS: usize = 8;
pub const LIST_FIELDS: usize = 32;
pub const ENTRY_FIELDS: usize = 13;
pub const ROUTE_FIELDS: usize = 41;
/// One route point on the wire.
pub const ROUTE_POINT_LEN: usize = 16;

/// Longest a record is on the wire: prefix, fields, and a text at its longest with its length byte.
pub const TRACK_MAX: usize = RECORD_PREFIX_LEN + TRACK_FIELDS;
pub const FLIGHT_MAX: usize = RECORD_PREFIX_LEN + FLIGHT_FIELDS;
pub const ALERT_MAX: usize = RECORD_PREFIX_LEN + ALERT_FIELDS + 1 + TEXT_MAX;
pub const STATUS_MAX: usize = RECORD_PREFIX_LEN + STATUS_FIELDS + 1 + TEXT_MAX;
pub const LIST_MAX: usize = RECORD_PREFIX_LEN + LIST_FIELDS + 1 + TEXT_MAX;
pub const ENTRY_MAX: usize = RECORD_PREFIX_LEN + ENTRY_FIELDS + 1 + TEXT_MAX;
