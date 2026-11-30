#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]
//! Plain time-window values and pure operations. This crate has no dependency on the private
//! sealed-data guard; tools construct the active window through `oa-sealed` and pass the value to
//! decoders.
#[cfg(not(target_pointer_width = "64"))]
compile_error!("oa-time-window supports 64-bit targets only");

/// A half-open span of Unix milliseconds, `from_ms <= t < to_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
// A7.2: cold decoder configuration passed once per input document.
pub struct DropWindow {
    from_ms: i64,
    to_ms: i64,
}

// Budget: one cold, two-field decoder setting.
const _: () = assert!(core::mem::size_of::<DropWindow>() == 16);

impl DropWindow {
    /// The span `from_ms` (inclusive) to `to_ms` (exclusive).
    pub const fn new(from_ms: i64, to_ms: i64) -> DropWindow {
        DropWindow { from_ms, to_ms }
    }

    /// A window that holds no time; for tests and fuzz targets only.
    pub const fn empty_for_tests_and_fuzz() -> DropWindow {
        DropWindow {
            from_ms: 0,
            to_ms: 0,
        }
    }

    /// A window that holds all representable timestamps.
    pub const fn all_time() -> DropWindow {
        DropWindow {
            from_ms: i64::MIN,
            to_ms: i64::MAX,
        }
    }
}

/// Convert nanoseconds to a millisecond window, rounding outward so no instant is uncovered.
pub const fn from_ns_span(from_ns: i64, to_ns: i64) -> DropWindow {
    let up = i64::div_euclid(to_ns, 1_000_000) + (i64::rem_euclid(to_ns, 1_000_000) != 0) as i64;
    DropWindow::new(i64::div_euclid(from_ns, 1_000_000), up)
}

/// Whether `t_ms` is in `window`.
pub const fn contains(window: DropWindow, t_ms: i64) -> bool {
    window.from_ms <= t_ms && t_ms < window.to_ms
}

/// The span, or `None` when the window is empty or inverted.
pub const fn span(window: DropWindow) -> Option<(i64, i64)> {
    if window.from_ms < window.to_ms {
        Some((window.from_ms, window.to_ms))
    } else {
        None
    }
}

/// A fixed-width civil timestamp prefix parsed without interpreting its suffix or precision.
/// Protocol callers retain their own timezone, fraction, year-window, and error policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold, copyable fixed-width timestamp fields shared across protocol decoders.
pub struct IsoPrefix {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

const _: () = assert!(core::mem::size_of::<IsoPrefix>() == 48);

/// Why the fixed-width `YYYY-MM-DDTHH:MM:SS` prefix could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsoPrefixError {
    Shape,
    Digit,
}

fn ascii_digits(bytes: &[u8], start: usize, width: usize) -> Result<i64, IsoPrefixError> {
    let end = start.checked_add(width).ok_or(IsoPrefixError::Shape)?;
    let digits = bytes.get(start..end).ok_or(IsoPrefixError::Shape)?;
    let mut value = 0i64;
    for &byte in digits {
        if !byte.is_ascii_digit() {
            return Err(IsoPrefixError::Digit);
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Ok(value)
}

/// Read the fixed 19-byte date/time prefix; leave suffix, fraction and date policy to the caller.
// Protocol contracts: OA-FIXM-002, OA-NOTAM-002, OA-TBFM-001, OA-TFMS-001, OA-AWC-001
pub fn parse_iso_prefix(bytes: &[u8]) -> Result<IsoPrefix, IsoPrefixError> {
    if bytes.len() < 19 {
        return Err(IsoPrefixError::Shape);
    }
    for (at, separator) in [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')] {
        if bytes.get(at) != Some(&separator) {
            return Err(IsoPrefixError::Shape);
        }
    }
    Ok(IsoPrefix {
        year: ascii_digits(bytes, 0, 4)?,
        month: ascii_digits(bytes, 5, 2)?,
        day: ascii_digits(bytes, 8, 2)?,
        hour: ascii_digits(bytes, 11, 2)?,
        minute: ascii_digits(bytes, 14, 2)?,
        second: ascii_digits(bytes, 17, 2)?,
    })
}

// Protocol contracts: OA-FIXM-021, OA-TBFM-025, OA-TFMS-030, OA-NOTAM-025, OA-AWC-024, OA-ASP-078
pub use oa_math::calendar::{days_from_civil, days_in_month, is_leap_year};

/// Why the TBFM/TFMS strict UTC millisecond parser refused a timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsoUtcMillisError {
    Shape,
    Digit,
    Fraction,
    Range,
}

/// Strict TBFM/TFMS UTC timestamp (`Z`, optional 1–3 millisecond digits, no leap second).
// Protocol contracts: OA-TBFM-001, OA-TBFM-002, OA-TFMS-001
pub fn parse_iso_utc_ms(bytes: &[u8]) -> Result<i64, IsoUtcMillisError> {
    use IsoUtcMillisError::{Digit, Fraction, Range, Shape};
    if !(20..=64).contains(&bytes.len()) {
        return Err(Shape);
    }
    let fields = parse_iso_prefix(bytes).map_err(|error| match error {
        IsoPrefixError::Shape => Shape,
        IsoPrefixError::Digit => Digit,
    })?;
    let mut millis = 0i64;
    let mut at = 19;
    if bytes.get(at) == Some(&b'.') {
        let count = bytes.len().saturating_sub(at + 2);
        if count == 0 {
            return Err(Shape);
        }
        if count > 3 {
            return Err(Fraction);
        }
        let fraction = ascii_digits(bytes, at + 1, count).map_err(|error| match error {
            IsoPrefixError::Shape => Shape,
            IsoPrefixError::Digit => Digit,
        })?;
        millis = fraction * 10i64.pow(3 - count as u32);
        at += 1 + count;
    }
    if bytes.get(at) != Some(&b'Z') || bytes.len() != at + 1 {
        return Err(Shape);
    }
    if !(1970..=9999).contains(&fields.year)
        || !(1..=12).contains(&fields.month)
        || fields.hour > 23
        || fields.minute > 59
        || fields.second > 59
    {
        return Err(Range);
    }
    let days = days_from_civil(fields.year, fields.month, fields.day).ok_or(Range)?;
    Ok(((days * 24 + fields.hour) * 60 + fields.minute) * 60_000 + fields.second * 1000 + millis)
}

#[cfg(test)]
mod tests {
    use super::{contains, from_ns_span, span, DropWindow};

    // REQ: OA-CORE-007
    #[test]
    fn half_open_and_empty_windows_keep_their_boundaries() {
        let w = DropWindow::new(-2, 3);
        assert_eq!(span(w), Some((-2, 3)));
        assert!(!contains(w, -3));
        assert!(contains(w, -2));
        assert!(contains(w, 2));
        assert!(!contains(w, 3));

        let empty = DropWindow::empty_for_tests_and_fuzz();
        assert_eq!(span(empty), None);
        assert!(!contains(empty, 0));
    }

    #[test]
    fn nanoseconds_round_outward_even_before_epoch() {
        assert_eq!(from_ns_span(1, 1), DropWindow::new(0, 1));
        assert_eq!(from_ns_span(-1, -1), DropWindow::new(-1, 0));
        assert_eq!(from_ns_span(-1_000_001, 1_000_001), DropWindow::new(-2, 2));
    }
}
