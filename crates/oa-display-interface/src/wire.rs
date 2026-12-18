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
/// The fields a minor 1 track record adds after the 54 of minor 0, without the trail.
pub const TRACK_SCOPE_FIELDS: usize = 65;
/// Most trail positions a track has.
pub const TRAIL_MAX: usize = 16;
/// The fields a minor 1 alert record adds after its text.
pub const ALERT_TAIL_FIELDS: usize = 3;
/// The fields of an inhibit area before its vertices and its label.
pub const INHIBIT_FIELDS: usize = 1 + 8 + 8 + 1;
/// The fields of the one facts record.
pub const FACTS_FIELDS: usize = 8 + 8 + 4 + 4 + 4;
/// The fields of an overlay before its vertices and its text.
pub const OVERLAY_FIELDS: usize = 1 + 1 + 4 * 4 + 4 + 8 + 8 + 2;
/// The fields of an aural event.
pub const AURAL_FIELDS: usize = 1 + 1 + 4 + 4 + 4 + 8 + 1 + 1 + 1 + 8;
/// One route point on the wire.
pub const ROUTE_POINT_LEN: usize = 16;
/// One trail or inhibit vertex on the wire.
pub const TRAIL_POINT_LEN: usize = 8;

/// Longest a record is on the wire: prefix, fields, and a text at its longest with its length byte.
pub const TRACK_MAX: usize =
    RECORD_PREFIX_LEN + TRACK_FIELDS + TRACK_SCOPE_FIELDS + TRAIL_MAX * TRAIL_POINT_LEN;
pub const FLIGHT_MAX: usize = RECORD_PREFIX_LEN + FLIGHT_FIELDS;
pub const ALERT_MAX: usize = RECORD_PREFIX_LEN + ALERT_FIELDS + 1 + TEXT_MAX + ALERT_TAIL_FIELDS;
pub const STATUS_MAX: usize = RECORD_PREFIX_LEN + STATUS_FIELDS + 1 + TEXT_MAX;
pub const LIST_MAX: usize = RECORD_PREFIX_LEN + LIST_FIELDS + 1 + TEXT_MAX;
pub const ENTRY_MAX: usize = RECORD_PREFIX_LEN + ENTRY_FIELDS + 1 + TEXT_MAX;
/// An inhibit area at its longest: prefix, fields, label and the most vertices.
pub const INHIBIT_MAX: usize =
    RECORD_PREFIX_LEN + INHIBIT_FIELDS + 1 + TEXT_MAX + 32 * TRAIL_POINT_LEN;
/// The facts record with its prefix.
pub const FACTS_MAX: usize = RECORD_PREFIX_LEN + FACTS_FIELDS;
/// An overlay at its longest, less its vertices (a frame is given room for those by count).
pub const OVERLAY_MAX: usize = RECORD_PREFIX_LEN + OVERLAY_FIELDS + 1 + TEXT_MAX;
/// An aural event with its prefix.
pub const AURAL_MAX: usize = RECORD_PREFIX_LEN + AURAL_FIELDS;
