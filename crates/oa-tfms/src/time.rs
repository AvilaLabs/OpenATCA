//! Strict ISO-8601 UTC timestamps to Unix milliseconds. Core (pure); allocates nothing.
//!
//! Accepted form, exactly: `YYYY-MM-DDTHH:MM:SS` then an optional `.` with one to three digits
//! then `Z`. Nothing else: no offsets, no lower case, no spaces, no leap second (`:60`), no
//! date-only or basic (compact) form. The date must exist (leap years honoured) and the year
//! lies in 1970..=9999. A fraction of one or two digits is read as tenths or hundredths of a
//! second; more than three digits is refused rather than rounded.

/// Why a timestamp was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeError {
    /// Wrong length or a separator in the wrong place.
    Shape,
    /// A non-digit where a digit belongs.
    Digit,
    /// A fraction of more than three digits.
    Fraction,
    /// Month, day, hour, minute or second out of range, or the year outside 1970..=9999.
    Range,
}

/// Parses a timestamp (see the module comment) to Unix milliseconds.
pub fn parse_iso_ms(s: &[u8]) -> Result<i64, TimeError> {
    oa_time_window::parse_iso_utc_ms(s).map_err(|error| match error {
        oa_time_window::IsoUtcMillisError::Shape => TimeError::Shape,
        oa_time_window::IsoUtcMillisError::Digit => TimeError::Digit,
        oa_time_window::IsoUtcMillisError::Fraction => TimeError::Fraction,
        oa_time_window::IsoUtcMillisError::Range => TimeError::Range,
    })
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod calendar_tests {
    use super::*;

    // REQ: OA-TFMS-030
    #[test]
    fn impossible_dates_and_years_out_of_range_are_refused() {
        for bad in [
            &b"2026-02-29T00:00:00Z"[..],
            b"2026-04-31T00:00:00Z",
            b"2026-11-15T24:00:00Z",
            b"1969-12-31T23:59:59Z",
            b"10000-01-01T00:00:00Z",
        ] {
            assert!(parse_iso_ms(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse_iso_ms(b"2026-11-15T00:00:00Z"),
            Ok(20_772 * 86_400_000)
        );
    }
}
