//! The decoder: bytes to a [`PresentationFrame`], refusing malformed input by a named reason, and
//! the rules for a section it does not know.

use crate::encode::frame_digest;
use crate::frame::{
    AlertRecord, AuralEvent, EmergencyNumber, EmergencyRecord, EmergencyText, EntryResult,
    FlightRecord, InhibitArea, ListRow, Overlay, PictureFacts, PresentationFrame, RoutePoint,
    RouteRecord, ScopeTarget, StatusRecord, TrackRecord, TrailPoint, ALT_REPORTED, AURAL_RAISED,
    AURAL_STOP, AURAL_STOP_DIVERGING, EMERGENCIES_MAX, EMERGENCY_FUEL_MAX, EMERGENCY_PERSONS_MAX,
    INTERFACE_MAJOR, KEY_RADAR_HANDLE, NOT_OBTAINED, OVERLAY_WX_CELL, OVERLAY_WX_EXTENT,
    OVERLAY_WX_LAYER, SECTION_ALERTS, SECTION_AURAL, SECTION_EMERGENCIES, SECTION_ENTRIES,
    SECTION_FACTS, SECTION_FLIGHTS, SECTION_INHIBITS, SECTION_LISTS, SECTION_OVERLAYS,
    SECTION_ROUTES, SECTION_STATUS, SECTION_TRACKS, WX_CELLS_MAX, WX_CURRENT, WX_LEVEL_NO_COVERAGE,
    WX_MODE_EN_ROUTE, WX_MODE_TERMINAL, WX_OUTSIDE, WX_STALE,
};
use crate::text::Text;
use crate::wire::{
    ALERT_FIELDS, ALERT_TAIL_FIELDS, AURAL_FIELDS, DIGEST_AT, ENTRY_FIELDS, FACTS_FIELDS,
    FLIGHT_FIELDS, HEADER_LEN, INHIBIT_FIELDS, LIST_FIELDS, MAGIC, OVERLAY_FIELDS,
    RECORD_PREFIX_LEN, ROUTE_FIELDS, ROUTE_POINT_LEN, SECTION_HEADER_LEN, STATUS_FIELDS,
    TRACK_FIELDS, TRACK_SCOPE_FIELDS, TRAIL_MAX, TRAIL_POINT_LEN,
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
    decode_into_checked(bytes, frame, None)
}

/// [`decode_into`] for bytes the caller has just encoded and holds the digest of (the one
/// `encode` returned): the digest field of the header must be that digest and the length must be
/// the length it states, and the bytes are not hashed again. Every other check is made.
pub fn decode_into_encoded(
    bytes: &[u8],
    frame: &mut PresentationFrame,
    digest: &[u8; 32],
) -> Result<DecodeInfo, DecodeError> {
    decode_into_checked(bytes, frame, Some(digest))
}

fn decode_into_checked(
    bytes: &[u8],
    frame: &mut PresentationFrame,
    known: Option<&[u8; 32]>,
) -> Result<DecodeInfo, DecodeError> {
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
    let sound = match known {
        Some(known) => *known == digest,
        None => frame_digest(bytes) == Some(digest),
    };
    if !sound {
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
            SECTION_TRACKS => tracks(tag, &mut body, frame)?,
            SECTION_FLIGHTS => records(tag, &mut body, &mut frame.flights, flight)?,
            SECTION_ALERTS => records(tag, &mut body, &mut frame.alerts, alert)?,
            SECTION_STATUS => records(tag, &mut body, &mut frame.statuses, status)?,
            SECTION_LISTS => records(tag, &mut body, &mut frame.lists, list_row)?,
            SECTION_ENTRIES => records(tag, &mut body, &mut frame.entries, entry)?,
            SECTION_ROUTES => routes(tag, &mut body, frame)?,
            SECTION_INHIBITS => inhibits(tag, &mut body, frame)?,
            SECTION_FACTS => facts(tag, &mut body, frame)?,
            SECTION_OVERLAYS => overlays(tag, &mut body, frame)?,
            SECTION_AURAL => records(tag, &mut body, &mut frame.aural, aural)?,
            SECTION_EMERGENCIES => {
                records(tag, &mut body, &mut frame.emergencies, emergency)?;
                if frame.emergencies.len() > EMERGENCIES_MAX {
                    return Err(DecodeError::ValueOutOfRange {
                        tag,
                        field: "emergencies",
                    });
                }
            }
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

/// Reads the tracks section: each record's fields, the scope's columns when the record has them,
/// and the trail, whose positions go to the frame's pool.
fn tracks(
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
        let mut t = track(tag, &mut r)?;
        if r.left() >= TRACK_SCOPE_FIELDS {
            let mut s = ScopeTarget {
                alt_ft: r.i32().ok_or(short(tag))?,
                ident_age_s: r.u32().ok_or(short(tag))?,
                r95_m_bits: r.u32().ok_or(short(tag))?,
                callsign: r.array().ok_or(short(tag))?,
                track_ddeg: r.u16().ok_or(short(tag))?,
                gs_dkt: r.u16().ok_or(short(tag))?,
                reacq_age_s: r.u16().ok_or(short(tag))?,
                ident: r.u16().ok_or(short(tag))?,
                flags: r.u16().ok_or(short(tag))?,
                vrate_fpm: i16::from_le_bytes(r.array().ok_or(short(tag))?),
                ident_state: r.u8().ok_or(short(tag))?,
                meas_age_s: r.u16().ok_or(short(tag))?,
                trail_len: r.u8().ok_or(short(tag))?,
                detail: r.u8().ok_or(short(tag))?,
                ground: r.u8().ok_or(short(tag))?,
                claims: r.u8().ok_or(short(tag))?,
                held: r.u8().ok_or(short(tag))?,
                flight_callsign: r.array().ok_or(short(tag))?,
                assigned_ft: r.i32().ok_or(short(tag))?,
                interim_ft: r.i32().ok_or(short(tag))?,
                owner: r.array().ok_or(short(tag))?,
                ring: r.u8().ok_or(short(tag))?,
                first_trail: 0,
            };
            if usize::from(s.trail_len) > TRAIL_MAX {
                return Err(DecodeError::ValueOutOfRange {
                    tag,
                    field: "trail_len",
                });
            }
            if usize::from(s.trail_len) > r.left() / TRAIL_POINT_LEN {
                return Err(short(tag));
            }
            s.first_trail = u32::try_from(frame.trail_points.len()).unwrap_or(u32::MAX);
            for _ in 0..s.trail_len {
                frame.trail_points.push(TrailPoint {
                    lat_e7: r.i32().ok_or(short(tag))?,
                    lon_e7: r.i32().ok_or(short(tag))?,
                });
            }
            t.scope = Some(s);
        }
        frame.tracks.push(t);
    }
    if body.left() > 0 {
        return Err(DecodeError::SectionTrailingBytes { tag });
    }
    Ok(())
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
        scope: None,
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

/// Reads the inhibit areas: each record's fields, its vertices (which go to the frame's pool) and
/// its label.
fn inhibits(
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
        if r.left() < INHIBIT_FIELDS + 1 {
            return Err(short(tag));
        }
        let mut area = InhibitArea {
            net: r.u8().ok_or(short(tag))?,
            start_ns: r.i64().ok_or(short(tag))?,
            end_ns: r.i64().ok_or(short(tag))?,
            first_vertex: 0,
            vertex_count: r.u8().ok_or(short(tag))?,
            label: crate::text::Text::EMPTY,
        };
        if usize::from(area.vertex_count) > crate::frame::INHIBIT_VERTICES_MAX {
            return Err(DecodeError::ValueOutOfRange {
                tag,
                field: "vertex_count",
            });
        }
        if usize::from(area.vertex_count) > r.left() / TRAIL_POINT_LEN {
            return Err(short(tag));
        }
        area.first_vertex = u32::try_from(frame.inhibit_points.len()).unwrap_or(u32::MAX);
        for _ in 0..area.vertex_count {
            frame.inhibit_points.push(TrailPoint {
                lat_e7: r.i32().ok_or(short(tag))?,
                lon_e7: r.i32().ok_or(short(tag))?,
            });
        }
        area.label = r.text().map_err(|f| text_error(tag, f))?;
        frame.inhibits.push(area);
    }
    if body.left() > 0 {
        return Err(DecodeError::SectionTrailingBytes { tag });
    }
    Ok(())
}

/// Reads the overlays section: each record's fields, its vertices (which go to the frame's pool)
/// and its text.
fn overlays(
    tag: u16,
    body: &mut Reader<'_>,
    frame: &mut PresentationFrame,
) -> Result<(), DecodeError> {
    let count = body.u32().ok_or(DecodeError::RecordTooShort { tag })?;
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    if count > body.left() / RECORD_PREFIX_LEN {
        return Err(DecodeError::CountExceedsBody { tag });
    }
    let mut weather = WxSeen::default();
    for _ in 0..count {
        let len = body.u16().ok_or(DecodeError::RecordOverrun { tag })?;
        let rec = body
            .take(usize::from(len))
            .ok_or(DecodeError::RecordOverrun { tag })?;
        let mut r = Reader::new(rec);
        if r.left() < OVERLAY_FIELDS + 1 {
            return Err(short(tag));
        }
        let mut o = Overlay {
            kind: r.u8().ok_or(short(tag))?,
            state: r.u8().ok_or(short(tag))?,
            a: r.i32().ok_or(short(tag))?,
            b: r.i32().ok_or(short(tag))?,
            c: r.i32().ok_or(short(tag))?,
            d: r.i32().ok_or(short(tag))?,
            e: r.u32().ok_or(short(tag))?,
            id: r.array().ok_or(short(tag))?,
            other: r.array().ok_or(short(tag))?,
            first_point: 0,
            point_count: r.u16().ok_or(short(tag))?,
            text: crate::text::Text::EMPTY,
        };
        if usize::from(o.point_count) > crate::frame::OVERLAY_POINTS_MAX {
            return Err(DecodeError::ValueOutOfRange {
                tag,
                field: "point_count",
            });
        }
        if usize::from(o.point_count) > r.left() / TRAIL_POINT_LEN {
            return Err(short(tag));
        }
        o.first_point = u32::try_from(frame.overlay_points.len()).unwrap_or(u32::MAX);
        for _ in 0..o.point_count {
            frame.overlay_points.push(TrailPoint {
                lat_e7: r.i32().ok_or(short(tag))?,
                lon_e7: r.i32().ok_or(short(tag))?,
            });
        }
        o.text = r.text().map_err(|f| text_error(tag, f))?;
        check_weather(tag, &o, &mut weather)?;
        frame.overlays.push(o);
    }
    // A layer that shows weather says where: without it an area with no data is not told apart.
    if weather.shows() && !weather.extent {
        return Err(DecodeError::ValueOutOfRange {
            tag,
            field: "wx_extent",
        });
    }
    if body.left() > 0 {
        return Err(DecodeError::SectionTrailingBytes { tag });
    }
    Ok(())
}

/// What the weather records so far were: the headers and rectangles, and the header's state.
#[derive(Default)]
struct WxSeen {
    headers: usize,
    cells: usize,
    /// The `state` of the header, once there is one.
    head: Option<u8>,
    /// The header's age is within its own limit: one that says current past it is stale.
    young: bool,
    /// The area the rectangles speak for was given.
    extent: bool,
}

impl WxSeen {
    /// Whether the header is one that rectangles may follow: current by its state and its age, and
    /// not outside the product's grid.
    fn shows(&self) -> bool {
        self.young
            && self
                .head
                .is_some_and(|h| h & 3 == WX_CURRENT && h & WX_OUTSIDE == 0)
    }
}

/// Whether a weather record's corners are in order and on the earth.
fn wx_corners(o: &Overlay) -> bool {
    let lat = -900_000_000..=900_000_000;
    let lon = -1_800_000_000..=1_800_000_000;
    o.a < o.c
        && o.b < o.d
        && lat.contains(&o.a)
        && lat.contains(&o.c)
        && lon.contains(&o.b)
        && lon.contains(&o.d)
}

/// The weather records of OA-WX-016: a header whose mode and state are known, at most one; after a
/// current one (its age from 0 to its limit) the area its rectangles speak for, once; then
/// rectangles, each of a level 1 to 6 or no coverage (an en route header: 2, 4, 6 or no coverage), at
/// most [`WX_CELLS_MAX`]; corners in order and on the earth, and no vertices. `seen` is what came before.
fn check_weather(tag: u16, o: &Overlay, seen: &mut WxSeen) -> Result<(), DecodeError> {
    let bad = |field| DecodeError::ValueOutOfRange { tag, field };
    match o.kind {
        OVERLAY_WX_LAYER => {
            seen.headers += 1;
            let (mode, fresh) = (o.state >> 4, o.state & 3);
            if seen.headers > 1 || o.point_count != 0 {
                return Err(bad("wx_layer"));
            }
            if mode != WX_MODE_EN_ROUTE && mode != WX_MODE_TERMINAL || fresh > WX_STALE {
                return Err(bad("wx_state"));
            }
            if (o.a < 0 && o.a != i32::MIN) || o.b < 1 || o.c < 0 || o.d < 0 {
                return Err(bad("wx_layer"));
            }
            seen.head = Some(o.state);
            seen.young = (0..=o.b).contains(&o.a);
        }
        OVERLAY_WX_EXTENT => {
            if !seen.shows() || seen.extent || seen.cells > 0 || o.state != 0 || o.point_count != 0
            {
                return Err(bad("wx_extent"));
            }
            if !wx_corners(o) {
                return Err(bad("wx_corners"));
            }
            seen.extent = true;
        }
        OVERLAY_WX_CELL => {
            seen.cells += 1;
            if seen.cells > WX_CELLS_MAX || o.point_count != 0 {
                return Err(bad("wx_cells"));
            }
            // Rectangles belong to a current layer: a stale or empty layer says it has none, and a
            // rectangle with no header has no layer.
            let Some(head) = seen.head else {
                return Err(bad("wx_cells"));
            };
            let mode = head >> 4;
            if !seen.shows() || !seen.extent {
                return Err(bad("wx_cells"));
            }
            let coverage = o.state == WX_LEVEL_NO_COVERAGE;
            if !(1..=6).contains(&o.state) && !coverage {
                return Err(bad("wx_level"));
            }
            if mode == WX_MODE_EN_ROUTE && !coverage && o.state % 2 == 1 {
                return Err(bad("wx_level"));
            }
            if !wx_corners(o) {
                return Err(bad("wx_corners"));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Reads the facts section: none, or one record.
fn facts(
    tag: u16,
    body: &mut Reader<'_>,
    frame: &mut PresentationFrame,
) -> Result<(), DecodeError> {
    let count = body.u32().ok_or(DecodeError::RecordTooShort { tag })?;
    if count > 1 {
        return Err(DecodeError::ValueOutOfRange {
            tag,
            field: "count",
        });
    }
    if count == 1 {
        let len = body.u16().ok_or(DecodeError::RecordOverrun { tag })?;
        let rec = body
            .take(usize::from(len))
            .ok_or(DecodeError::RecordOverrun { tag })?;
        let mut r = Reader::new(rec);
        if r.left() < FACTS_FIELDS {
            return Err(short(tag));
        }
        frame.facts = Some(PictureFacts {
            newest_track_ns: r.i64().ok_or(short(tag))?,
            frozen_limit_ns: r.i64().ok_or(short(tag))?,
            flags: r.u32().ok_or(short(tag))?,
            terrain_refused_caution: r.u32().ok_or(short(tag))?,
            terrain_refused_warning: r.u32().ok_or(short(tag))?,
        });
    }
    if body.left() > 0 {
        return Err(DecodeError::SectionTrailingBytes { tag });
    }
    Ok(())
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
        doubt: 0,
        tie: 0,
        state: 0,
    };
    let mut a = a;
    if r.left() >= ALERT_TAIL_FIELDS {
        a.doubt = r.u8().ok_or(short(tag))?;
        a.tie = r.u8().ok_or(short(tag))?;
        a.state = r.u8().ok_or(short(tag))?;
    }
    if a.grade > 3 {
        return Err(DecodeError::ValueOutOfRange {
            tag,
            field: "grade",
        });
    }
    Ok(a)
}

fn emergency_text(tag: u16, r: &mut Reader<'_>) -> Result<EmergencyText, DecodeError> {
    Ok(EmergencyText {
        at_ns: r.i64().ok_or(short(tag))?,
        by: r.array().ok_or(short(tag))?,
        text: r.text().map_err(|f| text_error(tag, f))?,
    })
}

fn emergency_number(tag: u16, r: &mut Reader<'_>) -> Result<EmergencyNumber, DecodeError> {
    Ok(EmergencyNumber {
        value: r.u32().ok_or(short(tag))?,
        at_ns: r.i64().ok_or(short(tag))?,
        by: r.array().ok_or(short(tag))?,
    })
}

/// One marked emergency. Its number is from 1.
fn emergency(tag: u16, r: &mut Reader<'_>) -> Result<EmergencyRecord, DecodeError> {
    let e = EmergencyRecord {
        id: r.u32().ok_or(short(tag))?,
        flags: r.u8().ok_or(short(tag))?,
        key: r.u32().ok_or(short(tag))?,
        alert_key: r.u32().ok_or(short(tag))?,
        gufi: r.array().ok_or(short(tag))?,
        callsign: r.array().ok_or(short(tag))?,
        marked_by: r.array().ok_or(short(tag))?,
        marked_ns: r.i64().ok_or(short(tag))?,
        lat_e7: r.i32().ok_or(short(tag))?,
        lon_e7: r.i32().ok_or(short(tag))?,
        position_ns: r.i64().ok_or(short(tag))?,
        alt_ft: r.i32().ok_or(short(tag))?,
        was: r.array().ok_or(short(tag))?,
        found_ns: r.i64().ok_or(short(tag))?,
        possible: r.u8().ok_or(short(tag))?,
        to: r.array().ok_or(short(tag))?,
        pass: r.array().ok_or(short(tag))?,
        more_passes: r.u8().ok_or(short(tag))?,
        plans: r.u8().ok_or(short(tag))?,
        aircraft_type: emergency_text(tag, r)?,
        nature: emergency_text(tag, r)?,
        wishes: emergency_text(tag, r)?,
        fuel_minutes: emergency_number(tag, r)?,
        persons: emergency_number(tag, r)?,
    };
    let range = |field: &'static str| Err(DecodeError::ValueOutOfRange { tag, field });
    if e.id == 0 {
        return range("id");
    }
    let over = |n: &EmergencyNumber, most: u32| n.value != NOT_OBTAINED && n.value > most;
    if over(&e.fuel_minutes, EMERGENCY_FUEL_MAX) {
        return range("fuel_minutes");
    }
    if over(&e.persons, EMERGENCY_PERSONS_MAX) {
        return range("persons");
    }
    if !(-900_000_000..=900_000_000).contains(&e.lat_e7) {
        return range("lat_e7");
    }
    if !(-1_800_000_000..=1_800_000_000).contains(&e.lon_e7) {
        return range("lon_e7");
    }
    Ok(e)
}

/// One aural event. A kind this version does not know is read (a later minor adds kinds, as it
/// adds status kinds); the values of the other fields are checked.
fn aural(tag: u16, r: &mut Reader<'_>) -> Result<AuralEvent, DecodeError> {
    if r.left() < AURAL_FIELDS {
        return Err(short(tag));
    }
    let e = AuralEvent {
        kind: r.u8().ok_or(short(tag))?,
        net: r.u8().ok_or(short(tag))?,
        key_a: r.u32().ok_or(short(tag))?,
        key_b: r.u32().ok_or(short(tag))?,
        key_c: r.u32().ok_or(short(tag))?,
        alert_start_ns: r.i64().ok_or(short(tag))?,
        grade: r.u8().ok_or(short(tag))?,
        phase: r.u8().ok_or(short(tag))?,
        stop_reason: r.u8().ok_or(short(tag))?,
        start_ns: r.i64().ok_or(short(tag))?,
    };
    let range = |field: &'static str| Err(DecodeError::ValueOutOfRange { tag, field });
    if e.kind == 0 {
        return range("kind");
    }
    if e.grade > 3 {
        return range("grade");
    }
    if e.phase > AURAL_RAISED {
        return range("phase");
    }
    // A stop says why, and only a stop does.
    if e.stop_reason > AURAL_STOP_DIVERGING || (e.phase == AURAL_STOP) != (e.stop_reason != 0) {
        return range("stop_reason");
    }
    Ok(e)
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
