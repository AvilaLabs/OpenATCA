//! Error kinds the replay counts. Core (pure, B1). Nothing that fails is skipped without being
//! counted under one of these (INTERFACES IF-R5, IF-R6).

/// One kind of failure. The discriminant indexes [`Errors`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ErrKind {
    /// A frame did not start with `OAF1`.
    FrameBadMagic,
    /// A frame's kind byte was not 1, 2 or 3.
    FrameUnknownKind,
    /// A frame claimed a payload over 4 MiB.
    FrameOversize,
    /// A frame's CRC-32 did not match.
    FrameCrc,
    /// A file ended inside a frame.
    FrameTruncated,
    /// A gzip recording was damaged.
    GzipDamaged,
    /// A gzip recording ended inside a member.
    GzipTruncated,
    /// A frame's receive time was earlier than one already seen; replay time did not go back.
    TimeRegression,
    /// An SFDPS payload was not well-formed XML within the limits.
    SfdpsXml,
    /// An SFDPS document whose root is not a FAA NAS 3.0 `MessageCollection`.
    SfdpsUnsupportedRoot,
    /// An SFDPS document with more elements than the decoder's limit.
    SfdpsTooManyElements,
    /// SFDPS messages past the point where the event table filled up (one count each).
    SfdpsRowCapacity,
    /// SFDPS messages past the point where the route text table filled up (one count each).
    SfdpsStringCapacity,
    /// An SFDPS decoder internal check failed.
    SfdpsInternal,
    /// An SFDPS message with no GUFI.
    SfdpsMissingGufi,
    /// An SFDPS message with a bad GUFI.
    SfdpsBadGufi,
    /// An SFDPS message with no timestamp.
    SfdpsMissingTimestamp,
    /// An SFDPS message with a bad timestamp.
    SfdpsBadTimestamp,
    /// An SFDPS message that is not a `FlightMessageType`.
    SfdpsNotFlight,
    /// An SFDPS message with two `flight` elements.
    SfdpsDuplicateFlight,
    /// A field of an accepted SFDPS row that was malformed (the row was kept without it).
    SfdpsField,
    /// A TBFM payload was not well-formed XML within the limits.
    TbfmXml,
    /// A TBFM document whose root is not a TBFM publication.
    TbfmNotTbfm,
    /// A TBFM document with a refused field (the whole message was refused).
    TbfmField,
    /// TBFM rows past the point where the row table filled up (one count each).
    TbfmCapacity,
    /// A row index the apply step could not resolve.
    BadRow,
    /// An ADS-B payload of the wrong length.
    AdsbLength,
    /// An ADS-B payload that does not start with `ADS1`.
    AdsbMagic,
    /// An ADS-B payload with an unsupported record length or a non-zero reserved field.
    AdsbLayout,
    /// An ADS-B payload with more records than a frame may carry.
    AdsbTooManyRows,
    /// An ADS-B record whose position or flags are out of range (dropped; the rest of the payload
    /// is kept).
    AdsbBadRecord,
    /// An ADS-B payload the decoder could not range-check (an internal inconsistency).
    AdsbInternal,
    /// A TFMS payload was not well-formed XML within the limits.
    TfmsXml,
    /// A TFMS document whose root is not a `tfmDataService` element.
    TfmsNotTfms,
    /// A TFMS document with a refused field (the whole message was refused).
    TfmsField,
    /// A TFMS document with more rows or text than the row tables hold.
    TfmsCapacity,
    /// An FNS payload was not well-formed XML within the limits.
    FnsXml,
    /// An FNS message the decoder refused whole (not AIXM, no or several events, no or bad
    /// event id, no NOTAM element).
    FnsRejected,
    /// An FNS document with more elements than the decoder's limit.
    FnsTooManyElements,
    /// An FNS document the row tables could not hold.
    FnsCapacity,
    /// An FNS row with no usable series, number and year: not applied.
    FnsNoKey,
    /// A field of an accepted FNS row that was malformed (the field was treated as absent).
    FnsField,
    /// A frame's reserved header bytes were not zero.
    FrameReserved,
    /// A confirmed step of the clock whose size does not fit in 64 bits: not applied, the clock
    /// is kept.
    ClockStepOverflow,
    /// A TBFM or TFMS row refused because its message time is more than 300 s after the frame's
    /// receive time.
    SourceTimeFuture,
    /// A TBFM or TFMS row refused because its callsign contradicts the flight it links to.
    ConflictRefused,
    /// A TBFM schedule-flag word kept as unknown, in an accepted message.
    TbfmUnknownWord,
    /// A TBFM speed kept with an unknown unit, in an accepted message.
    TbfmUnknownUnit,
    /// TBFM elements, attributes and namespaces the decoder does not know, in accepted messages.
    TbfmUnknownPath,
    /// TBFM elements the decoder knows and deliberately does not store, in accepted messages.
    TbfmIgnoredPath,
    /// A TFMS vocabulary word kept as unknown, in an accepted document.
    TfmsUnknownWord,
    /// A TFMS speed kept with an unknown unit, in an accepted document.
    TfmsUnknownUnit,
    /// TFMS elements, attributes and namespaces the decoder does not know, in accepted documents.
    TfmsUnknownPath,
    /// TFMS elements the decoder knows and deliberately does not store, in accepted documents.
    TfmsIgnoredPath,
}

/// Number of [`ErrKind`] values.
pub const ERR_COUNT: usize = 54;

/// Display names, indexed by `ErrKind as usize`.
pub const ERR_NAMES: [&str; ERR_COUNT] = [
    "frame-bad-magic",
    "frame-unknown-kind",
    "frame-oversize",
    "frame-crc",
    "frame-truncated",
    "gzip-damaged",
    "gzip-truncated",
    "time-regression",
    "sfdps-xml",
    "sfdps-unsupported-root",
    "sfdps-too-many-elements",
    "sfdps-row-capacity",
    "sfdps-string-capacity",
    "sfdps-internal",
    "sfdps-missing-gufi",
    "sfdps-bad-gufi",
    "sfdps-missing-timestamp",
    "sfdps-bad-timestamp",
    "sfdps-not-flight",
    "sfdps-duplicate-flight",
    "sfdps-field",
    "tbfm-xml",
    "tbfm-not-tbfm",
    "tbfm-field",
    "tbfm-capacity",
    "bad-row",
    "adsb-length",
    "adsb-magic",
    "adsb-layout",
    "adsb-too-many-rows",
    "adsb-bad-record",
    "adsb-internal",
    "tfms-xml",
    "tfms-not-tfms",
    "tfms-field",
    "tfms-capacity",
    "fns-xml",
    "fns-rejected",
    "fns-too-many-elements",
    "fns-capacity",
    "fns-no-key",
    "fns-field",
    "frame-reserved",
    "clock-step-overflow",
    "source-time-future",
    "conflict-refused",
    "tbfm-unknown-word",
    "tbfm-unknown-unit",
    "tbfm-unknown-path",
    "tbfm-ignored-path",
    "tfms-unknown-word",
    "tfms-unknown-unit",
    "tfms-unknown-path",
    "tfms-ignored-path",
];

/// Counts by [`ErrKind`].
pub type Errors = [u64; ERR_COUNT];

/// Adds `n` to the count for `k`.
pub fn count_error(e: &mut Errors, k: ErrKind, n: u64) {
    if let Some(c) = e.get_mut(k as usize) {
        *c = c.saturating_add(n);
    }
}

/// The sum of all counts.
pub fn errors_total(e: &Errors) -> u64 {
    e.iter().fold(0u64, |a, &b| a.saturating_add(b))
}

/// What the TBFM and TFMS decoders were unsure of but did not drop: words kept as unknown, speeds
/// with an unknown unit, unknown paths and ignored paths (OA-TFMS-034).
pub const DOUBT_KINDS: [ErrKind; 8] = [
    ErrKind::TbfmUnknownWord,
    ErrKind::TbfmUnknownUnit,
    ErrKind::TbfmUnknownPath,
    ErrKind::TbfmIgnoredPath,
    ErrKind::TfmsUnknownWord,
    ErrKind::TfmsUnknownUnit,
    ErrKind::TfmsUnknownPath,
    ErrKind::TfmsIgnoredPath,
];

/// The sum of the counts in [`DOUBT_KINDS`].
pub fn doubt_total(e: &Errors) -> u64 {
    DOUBT_KINDS.iter().fold(0u64, |a, &k| {
        a.saturating_add(e.get(k as usize).copied().unwrap_or(0))
    })
}

/// The sum of the counts of elements the decoders know and deliberately do not store. Every real
/// message has some (free text, adaptation bodies), so they are not what makes a replay partial.
pub fn ignored_total(e: &Errors) -> u64 {
    [ErrKind::TbfmIgnoredPath, ErrKind::TfmsIgnoredPath]
        .iter()
        .fold(0u64, |a, &k| {
            a.saturating_add(e.get(k as usize).copied().unwrap_or(0))
        })
}

/// The [`ErrKind`] of an SFDPS reject reason index (`oa_fixm::Reject as usize`).
pub fn sfdps_reject_kind(i: usize) -> ErrKind {
    match i {
        0 => ErrKind::SfdpsMissingGufi,
        1 => ErrKind::SfdpsBadGufi,
        2 => ErrKind::SfdpsMissingTimestamp,
        3 => ErrKind::SfdpsBadTimestamp,
        4 => ErrKind::SfdpsNotFlight,
        _ => ErrKind::SfdpsDuplicateFlight,
    }
}
