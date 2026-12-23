//! The one error type of this crate. Every refusal names what was refused and where; nothing is
//! passed on after one (RULESET E5).

use oa_zip::InflateError;
use std::fmt;

/// Why an input was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub enum WxError {
    /// Input ended inside the named structure.
    Truncated(&'static str),
    /// The bytes at the given offset are not the `GRIB` indicator.
    NotGrib { offset: usize },
    /// Edition other than 2.
    UnsupportedEdition(u8),
    /// A message length outside `[41, MAX_MESSAGE_BYTES]`, or one that is not the input's length.
    BadMessageLength(u64),
    /// The message does not end in `7777` where its length says it does.
    BadEndMarker,
    /// A section length is impossible (too short, or runs past the message).
    BadSectionLength { section: u8, length: u32 },
    /// A section appeared where the section order does not allow it.
    SectionOrder { section: u8 },
    /// Something required (the named section) never appeared.
    MissingSection(&'static str),
    /// A second field in the message: the product is one field in one message.
    TooManyFields,
    /// Grid definition template other than 3.0.
    UnsupportedGridTemplate(u16),
    /// A grid definition value is impossible or outside what the product uses.
    BadGrid(&'static str),
    /// More points than `MAX_GRID_POINTS`, a side over `MAX_SIDE`, or a count that is not the
    /// grid's.
    GridPoints(u64),
    /// Scanning mode other than 0x00 (rows west to east, the first row northernmost).
    UnsupportedScanMode(u8),
    /// A field that is not the merged reflectivity QC composite (discipline 209, category 10,
    /// number 0).
    UnsupportedProduct {
        discipline: u8,
        category: u8,
        number: u8,
    },
    /// Product definition template other than 4.0.
    UnsupportedProductTemplate(u16),
    /// A product definition value is impossible or outside what the product uses.
    BadProduct(&'static str),
    /// Data representation template other than 5.41.
    UnsupportedPacking(u16),
    /// A data representation or data section value is impossible or outside the product's.
    BadPacking(&'static str),
    /// Points whose value is neither one of the product's two codes nor a reflectivity from
    /// [`crate::MIN_TENTHS`] to [`crate::MAX_TENTHS`].
    BadValues { count: u64 },
    /// A bitmap indicator other than 255 (no bitmap): the product carries its own no-value codes.
    BitmapPresent(u8),
    /// The production status of the file is a test's: its weather is not to be believed.
    TestProduct(u8),
    /// The reference time is not a valid observation time.
    BadTime(&'static str),
    /// The PNG data is malformed or outside the profile (greyscale, 8 or 16 bits, no
    /// interlacing).
    BadPng(&'static str),
    /// A PNG chunk's CRC-32 is not the one it carries.
    PngCrc { chunk: [u8; 4] },
    /// The deflate stream of the PNG is invalid or longer than the image.
    Inflate(InflateError),
    /// The gzip layer of a file is malformed, over the size limit, or not whole.
    Gzip(&'static str),
    /// The product's valid time is later than the clock by more than the tolerance.
    FutureData { ahead_s: i64 },
    /// The window or the limits given to the layer are impossible.
    BadWindow(&'static str),
}

impl fmt::Display for WxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WxError::Truncated(what) => write!(f, "input ends inside {what}"),
            WxError::NotGrib { offset } => write!(f, "no GRIB indicator at byte {offset}"),
            WxError::UnsupportedEdition(e) => write!(f, "GRIB edition {e} is not supported"),
            WxError::BadMessageLength(n) => write!(f, "message length {n} is out of bounds"),
            WxError::BadEndMarker => write!(f, "message does not end in 7777"),
            WxError::BadSectionLength { section, length } => {
                write!(f, "section {section} has impossible length {length}")
            }
            WxError::SectionOrder { section } => write!(f, "section {section} is out of order"),
            WxError::MissingSection(what) => write!(f, "missing {what}"),
            WxError::TooManyFields => write!(f, "more than one field in the message"),
            WxError::UnsupportedGridTemplate(t) => {
                write!(f, "grid template 3.{t} is not supported")
            }
            WxError::BadGrid(why) => write!(f, "bad grid definition: {why}"),
            WxError::GridPoints(n) => write!(f, "{n} grid points is out of bounds"),
            WxError::UnsupportedScanMode(m) => {
                write!(f, "scanning mode {m:#04x} is not supported")
            }
            WxError::UnsupportedProduct {
                discipline,
                category,
                number,
            } => write!(
                f,
                "product {discipline}-{category}-{number} is not the merged reflectivity QC composite"
            ),
            WxError::UnsupportedProductTemplate(t) => {
                write!(f, "product template 4.{t} is not supported")
            }
            WxError::BadProduct(why) => write!(f, "bad product definition: {why}"),
            WxError::UnsupportedPacking(t) => {
                write!(f, "data representation template 5.{t} is not supported")
            }
            WxError::BadPacking(why) => write!(f, "bad data packing: {why}"),
            WxError::BadValues { count } => write!(
                f,
                "{count} values are neither a code of the product nor {} to {} dBZ",
                crate::MIN_TENTHS / 10,
                crate::MAX_TENTHS / 10
            ),
            WxError::BitmapPresent(i) => write!(f, "bitmap indicator {i} is not supported"),
            WxError::TestProduct(s) => {
                write!(f, "production status {s} says the file is a test")
            }
            WxError::BadTime(why) => write!(f, "bad reference time: {why}"),
            WxError::BadPng(why) => write!(f, "bad PNG data: {why}"),
            WxError::PngCrc { chunk } => write!(
                f,
                "PNG chunk {} fails its CRC-32",
                String::from_utf8_lossy(chunk)
            ),
            WxError::Inflate(e) => write!(f, "PNG data: {e}"),
            WxError::Gzip(why) => write!(f, "gzip layer: {why}"),
            WxError::FutureData { ahead_s } => {
                write!(f, "valid time is {ahead_s} s ahead of the clock")
            }
            WxError::BadWindow(why) => write!(f, "bad window: {why}"),
        }
    }
}

impl std::error::Error for WxError {}
