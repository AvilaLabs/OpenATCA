//! The decoder: bytes to a [`PresentationFrame`], refusing malformed input by a named reason, and
//! the rules for a section it does not know.

use crate::encode::frame_digest;
use crate::frame::{
    AlertRecord, EntryResult, FlightRecord, ListRow, PresentationFrame, RoutePoint, RouteRecord,
    StatusRecord, TrackRecord, ALT_REPORTED, INTERFACE_MAJOR, KEY_RADAR_HANDLE, SECTION_ALERTS,
    SECTION_ENTRIES, SECTION_FLIGHTS, SECTION_LISTS, SECTION_ROUTES, SECTION_STATUS,
    SECTION_TRACKS,
};
use crate::text::Text;
use crate::wire::{
    ALERT_FIELDS, DIGEST_AT, ENTRY_FIELDS, FLIGHT_FIELDS, HEADER_LEN, LIST_FIELDS, MAGIC,
    RECORD_PREFIX_LEN, ROUTE_FIELDS, ROUTE_POINT_LEN, SECTION_HEADER_LEN, STATUS_FIELDS,
    TRACK_FIELDS,
};

/// Why a display cannot take the frame as written by an engine of this interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionReason {
    /// The frame's major version is not [`INTERFACE_MAJOR`].
    MajorDiffers { found: u16 },
    /// The frame holds a section marked required that this version does not know.
    UnknownRequiredSection { tag: u16 },
}

/// Why a frame was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Fewer bytes than a header.
    TooShort,
    /// The first four bytes are not the magic.
    BadMagic,
    /// The display cannot present this frame as current: it shows INTERFACE VERSION NOT SUPPORTED.
    InterfaceVersionNotSupported(VersionReason),
    /// The header's frame length is not the number of bytes given.
    LengthMismatch,
    /// The digest in the header is not the digest of the frame.
    DigestMismatch,
    /// The header's section count is not the number of sections found.
    SectionCountMismatch,
    /// Fewer bytes than a section header remain.
    SectionHeaderTruncated,
    /// A section's body is longer than the bytes that remain.
    SectionOverrun { tag: u16 },
    /// A tag is not above the one before it (a section twice, or out of order).
    SectionOutOfOrder { tag: u16 },
    /// A section's record count cannot fit its body.
    CountExceedsBody { tag: u16 },
    /// A record's length runs past its section.
    RecordOverrun { tag: u16 },
    /// A record is shorter than the fields of this version.
    RecordTooShort { tag: u16 },
    /// A section's body holds bytes after its last record.
    SectionTrailingBytes { tag: u16 },
    /// A text is longer than the limit or holds a byte outside 0x20 to 0x7E.
    BadText { tag: u16 },
    /// A field holds a value this version does not define for it.
    ValueOutOfRange { tag: u16, field: &'static str },
}

impl DecodeError {
    /// The reason as a name, for a log or a conformance report.
    pub const fn reason(self) -> &'static str {
        match self {
            DecodeError::TooShort => "too_short",
            DecodeError::BadMagic => "bad_magic",
            DecodeError::InterfaceVersionNotSupported(VersionReason::MajorDiffers { .. }) => {
                "interface_version_not_supported_major"
            }
            DecodeError::InterfaceVersionNotSupported(VersionReason::UnknownRequiredSection {
                ..
            }) => "interface_version_not_supported_required_section",
            DecodeError::LengthMismatch => "length_mismatch",
            DecodeError::DigestMismatch => "digest_mismatch",
            DecodeError::SectionCountMismatch => "section_count_mismatch",
            DecodeError::SectionHeaderTruncated => "section_header_truncated",
            DecodeError::SectionOverrun { .. } => "section_overrun",
            DecodeError::SectionOutOfOrder { .. } => "section_out_of_order",
            DecodeError::CountExceedsBody { .. } => "count_exceeds_body",
            DecodeError::RecordOverrun { .. } => "record_overrun",
            DecodeError::RecordTooShort { .. } => "record_too_short",
            DecodeError::SectionTrailingBytes { .. } => "section_trailing_bytes",
            DecodeError::BadText { .. } => "bad_text",
            DecodeError::ValueOutOfRange { .. } => "value_out_of_range",
        }
    }

    /// True when the display must show INTERFACE VERSION NOT SUPPORTED and not present the frame
    /// as current.
    pub const fn is_version_not_supported(self) -> bool {
        matches!(self, DecodeError::InterfaceVersionNotSupported(_))
    }
}

/// What a decode learned besides the records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeInfo {
    /// The digest the header carries (which has been checked).
    pub digest: [u8; 32],
    /// Sections of an unknown tag that were not required, and so skipped.
    pub skipped_sections: u32,
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn left(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let out = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(out)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }

    fn i64(&mut self) -> Option<i64> {
        self.array().map(i64::from_le_bytes)
    }

    fn text(&mut self) -> Result<Text, TextFault> {
        let len = usize::from(self.u8().ok_or(TextFault::Short)?);
        let bytes = self.take(len).ok_or(TextFault::Short)?;
        Text::from_wire(bytes).ok_or(TextFault::Bad)
    }
}

enum TextFault {
    Short,
    Bad,
}

fn text_error(tag: u16, fault: TextFault) -> DecodeError {
    match fault {
        TextFault::Short => DecodeError::RecordTooShort { tag },
        TextFault::Bad => DecodeError::BadText { tag },
    }
}

/// Decodes `bytes` into a new frame.
pub fn decode(bytes: &[u8]) -> Result<(PresentationFrame, DecodeInfo), DecodeError> {
    let mut frame = PresentationFrame::default();
    let info = decode_into(bytes, &mut frame)?;
    Ok((frame, info))
}

/// Decodes `bytes` into `frame`, emptying its sections first and keeping their room. On an error
/// the frame holds what was read before it.
pub fn decode_into(bytes: &[u8], frame: &mut PresentationFrame) -> Result<DecodeInfo, DecodeError> {
    frame.clear();
    let mut r = Reader::new(bytes);
    if bytes.len() < HEADER_LEN {
        return Err(DecodeError::TooShort);
    }
    if r.take(4) != Some(&MAGIC[..]) {
        return Err(DecodeError::BadMagic);
    }
    let too_short = || DecodeError::TooShort;
    frame.header.major = r.u16().ok_or_else(too_short)?;
    frame.header.minor = r.u16().ok_or_else(too_short)?;
    if frame.header.major != INTERFACE_MAJOR {
        return Err(DecodeError::InterfaceVersionNotSupported(
            VersionReason::MajorDiffers {
                found: frame.header.major,
            },
        ));
    }
    let length = r.u32().ok_or_else(too_short)?;
    let sections = r.u32().ok_or_else(too_short)?;
    frame.header.sequence = r.u64().ok_or_else(too_short)?;
    frame.header.engine_time_ns = r.i64().ok_or_else(too_short)?;
    frame.header.build_id = r.array().ok_or_else(too_short)?;
    frame.header.adaptation = r.array().ok_or_else(too_short)?;
    let digest: [u8; 32] = r.array().ok_or_else(too_short)?;
    if usize::try_from(length).ok() != Some(bytes.len()) {
        return Err(DecodeError::LengthMismatch);
    }
    if frame_digest(bytes) != Some(digest) {
        return Err(DecodeError::DigestMismatch);
    }
    let mut info = DecodeInfo {
        digest,
        skipped_sections: 0,
    };
    let mut seen = 0u32;
    let mut last_tag = 0u16;
    while r.left() > 0 {
        let head_err = DecodeError::SectionHeaderTruncated;
        if r.left() < SECTION_HEADER_LEN {
            return Err(head_err);
        }
        let tag = r.u16().ok_or(head_err)?;
        let flags = r.u16().ok_or(head_err)?;
        let body_len = usize::try_from(r.u32().ok_or(head_err)?).unwrap_or(usize::MAX);
        if tag <= last_tag {
            return Err(DecodeError::SectionOutOfOrder { tag });
        }
        last_tag = tag;
        seen = seen.saturating_add(1);
        let body = r
            .take(body_len)
            .ok_or(DecodeError::SectionOverrun { tag })?;
        let mut body = Reader::new(body);
        match tag {
            SECTION_TRACKS => records(tag, &mut body, &mut frame.tracks, track)?,
            SECTION_FLIGHTS => records(tag, &mut body, &mut frame.flights, flight)?,
            SECTION_ALERTS => records(tag, &mut body, &mut frame.alerts, alert)?,
            SECTION_STATUS => records(tag, &mut body, &mut frame.statuses, status)?,
            SECTION_LISTS => records(tag, &mut body, &mut frame.lists, list_row)?,
            SECTION_ENTRIES => records(tag, &mut body, &mut frame.entries, entry)?,
            SECTION_ROUTES => routes(tag, &mut body, frame)?,
            _ if flags & 1 == 1 => {
                return Err(DecodeError::InterfaceVersionNotSupported(
                    VersionReason::UnknownRequiredSection { tag },
                ));
            }
            _ => info.skipped_sections += 1,
        }
    }
    if seen != sections {
        return Err(DecodeError::SectionCountMismatch);
    }
    Ok(info)
}

/// Reads a section body: a count, then that many length-prefixed records. The fields of a record
/// that this version knows are read; bytes after them (fields of a later minor version) are
/// skipped.
fn records<T>(
    tag: u16,
    body: &mut Reader<'_>,
    out: &mut alloc::vec::Vec<T>,
    one: fn(u16, &mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<(), DecodeError> {
    let count = body.u32().ok_or(DecodeError::RecordTooShort { tag })?;
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    // Every record is at least its prefix long, so a count above this cannot be true.
    if count > body.left() / RECORD_PREFIX_LEN {
        return Err(DecodeError::CountExceedsBody { tag });
    }
    for _ in 0..count {
        let len = body.u16().ok_or(DecodeError::RecordOverrun { tag })?;
        let rec = body
            .take(usize::from(len))
            .ok_or(DecodeError::RecordOverrun { tag })?;
        out.push(one(tag, &mut Reader::new(rec))?);
    }
    if body.left() > 0 {
        return Err(DecodeError::SectionTrailingBytes { tag });
    }
    Ok(())
}

fn short(tag: u16) -> DecodeError {
    DecodeError::RecordTooShort { tag }
}

fn track(tag: u16, r: &mut Reader<'_>) -> Result<TrackRecord, DecodeError> {
    if r.left() < TRACK_FIELDS {
        return Err(short(tag));
    }
    let t = TrackRecord {
        key: r.u32().ok_or(short(tag))?,
        key_kind: r.u8().ok_or(short(tag))?,
        lat_e7: r.i32().ok_or(short(tag))?,
        lon_e7: r.i32().ok_or(short(tag))?,
        altitude_ft: r.i32().ok_or(short(tag))?,
        altitude_kind: r.u8().ok_or(short(tag))?,
        east_mmps: r.i32().ok_or(short(tag))?,
        north_mmps: r.i32().ok_or(short(tag))?,
        vertical_rate_fpm: r.i32().ok_or(short(tag))?,
        callsign: r.array().ok_or(short(tag))?,
        beacon_code: r.u16().ok_or(short(tag))?,
        beacon_state: r.u8().ok_or(short(tag))?,
        source_mix: r.u8().ok_or(short(tag))?,
        doubt: r.u32().ok_or(short(tag))?,
        r95_mm: r.u32().ok_or(short(tag))?,
        meas_age_ms: r.u32().ok_or(short(tag))?,
    };
    if t.key_kind > KEY_RADAR_HANDLE {
        return Err(DecodeError::ValueOutOfRange {
            tag,
            field: "key_kind",
        });
    }
    if t.altitude_kind > ALT_REPORTED {
        return Err(DecodeError::ValueOutOfRange {
            tag,
            field: "altitude_kind",
        });
    }
    Ok(t)
}

fn flight(tag: u16, r: &mut Reader<'_>) -> Result<FlightRecord, DecodeError> {
    if r.left() < FLIGHT_FIELDS {
        return Err(short(tag));
    }
    Ok(FlightRecord {
        key: r.u32().ok_or(short(tag))?,
        gufi: r.array().ok_or(short(tag))?,
        callsign: r.array().ok_or(short(tag))?,
        join: r.u8().ok_or(short(tag))?,
        plan_state: r.u8().ok_or(short(tag))?,
        assigned_ft: r.i32().ok_or(short(tag))?,
        interim_ft: r.i32().ok_or(short(tag))?,
        departure: r.array().ok_or(short(tag))?,
        destination: r.array().ok_or(short(tag))?,
        owner: r.array().ok_or(short(tag))?,
        handoff_state: r.u8().ok_or(short(tag))?,
        handoff_from: r.array().ok_or(short(tag))?,
        handoff_to: r.array().ok_or(short(tag))?,
        handoff_accepted_by: r.array().ok_or(short(tag))?,
        pointout: r.u8().ok_or(short(tag))?,
        doubt: r.u8().ok_or(short(tag))?,
    })
}

fn alert(tag: u16, r: &mut Reader<'_>) -> Result<AlertRecord, DecodeError> {
    if r.left() < ALERT_FIELDS + 1 {
        return Err(short(tag));
    }
    let a = AlertRecord {
        net: r.u8().ok_or(short(tag))?,
        key_a: r.u32().ok_or(short(tag))?,
        key_b: r.u32().ok_or(short(tag))?,
        start_ns: r.i64().ok_or(short(tag))?,
        grade: r.u8().ok_or(short(tag))?,
        ack: r.u8().ok_or(short(tag))?,
        flags: r.u8().ok_or(short(tag))?,
        rank: r.u16().ok_or(short(tag))?,
        mark_a: r.u32().ok_or(short(tag))?,
        mark_b: r.u32().ok_or(short(tag))?,
        margin: r.i32().ok_or(short(tag))?,
        msg: r.u16().ok_or(short(tag))?,
        key_c: r.u32().ok_or(short(tag))?,
        text: r.text().map_err(|f| text_error(tag, f))?,
    };
    if a.grade > 3 {
        return Err(DecodeError::ValueOutOfRange {
            tag,
            field: "grade",
        });
    }
    Ok(a)
}

fn status(tag: u16, r: &mut Reader<'_>) -> Result<StatusRecord, DecodeError> {
    if r.left() < STATUS_FIELDS + 1 {
        return Err(short(tag));
    }
    Ok(StatusRecord {
        rank: r.u16().ok_or(short(tag))?,
        kind: r.u8().ok_or(short(tag))?,
        subject: r.u8().ok_or(short(tag))?,
        flags: r.u8().ok_or(short(tag))?,
        next_step: r.u8().ok_or(short(tag))?,
        msg: r.u16().ok_or(short(tag))?,
        text: r.text().map_err(|f| text_error(tag, f))?,
    })
}

fn list_row(tag: u16, r: &mut Reader<'_>) -> Result<ListRow, DecodeError> {
    if r.left() < LIST_FIELDS + 1 {
        return Err(short(tag));
    }
    Ok(ListRow {
        list: r.u8().ok_or(short(tag))?,
        state: r.u8().ok_or(short(tag))?,
        ident: r.array().ok_or(short(tag))?,
        other: r.array().ok_or(short(tag))?,
        time_ns: r.i64().ok_or(short(tag))?,
        number: r.i32().ok_or(short(tag))?,
        msg: r.u16().ok_or(short(tag))?,
        text: r.text().map_err(|f| text_error(tag, f))?,
    })
}

fn entry(tag: u16, r: &mut Reader<'_>) -> Result<EntryResult, DecodeError> {
    if r.left() < ENTRY_FIELDS + 1 {
        return Err(short(tag));
    }
    Ok(EntryResult {
        entry_seq: r.u64().ok_or(short(tag))?,
        channel: r.u8().ok_or(short(tag))?,
        state: r.u8().ok_or(short(tag))?,
        next_step: r.u8().ok_or(short(tag))?,
        msg: r.u16().ok_or(short(tag))?,
        text: r.text().map_err(|f| text_error(tag, f))?,
    })
}

/// Reads the routes section: each record's fields, then its points, which go to the frame's pool.
fn routes(
    tag: u16,
    body: &mut Reader<'_>,
    frame: &mut PresentationFrame,
) -> Result<(), DecodeError> {
    let count = body.u32().ok_or(DecodeError::RecordTooShort { tag })?;
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    if count > body.left() / RECORD_PREFIX_LEN {
        return Err(DecodeError::CountExceedsBody { tag });
    }
    for _ in 0..count {
        let len = body.u16().ok_or(DecodeError::RecordOverrun { tag })?;
        let rec = body
            .take(usize::from(len))
            .ok_or(DecodeError::RecordOverrun { tag })?;
        let mut r = Reader::new(rec);
        if r.left() < ROUTE_FIELDS {
            return Err(short(tag));
        }
        let mut record = RouteRecord {
            key: r.u32().ok_or(short(tag))?,
            gufi: r.array().ok_or(short(tag))?,
            eta_state: r.u8().ok_or(short(tag))?,
            eta_ns: r.i64().ok_or(short(tag))?,
            eta_fix: r.array().ok_or(short(tag))?,
            total_points: r.u16().ok_or(short(tag))?,
            first_point: 0,
            point_count: r.u16().ok_or(short(tag))?,
        };
        if usize::from(record.point_count) > r.left() / ROUTE_POINT_LEN {
            return Err(short(tag));
        }
        if record.point_count > record.total_points {
            return Err(DecodeError::ValueOutOfRange {
                tag,
                field: "point_count",
            });
        }
        record.first_point = u32::try_from(frame.route_points.len()).unwrap_or(u32::MAX);
        for _ in 0..record.point_count {
            frame.route_points.push(RoutePoint {
                lat_e7: r.i32().ok_or(short(tag))?,
                lon_e7: r.i32().ok_or(short(tag))?,
                ident: r.array().ok_or(short(tag))?,
            });
        }
        frame.routes.push(record);
    }
    if body.left() > 0 {
        return Err(DecodeError::SectionTrailingBytes { tag });
    }
    Ok(())
}

// The digest field is read from the header; this keeps the offset the encoder writes it at honest.
const _: () = assert!(DIGEST_AT + 32 == HEADER_LEN);
