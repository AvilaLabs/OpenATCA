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

/// Whether `y` is a Gregorian leap year.
pub fn is_leap(y: i64) -> bool {
    oa_time_window::is_leap_year(y)
}

/// Days in month `m` (1..=12) of year `y`; 0 for any other month.
pub fn days_in_month(y: i64, m: i64) -> i64 {
    oa_time_window::days_in_month(y, m).unwrap_or(0)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's `days_from_civil`), for years 1970
/// to 9999 and dates that exist; `None` for any other year, month or day.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    oa_time_window::days_from_civil(y, m, d)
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

    // (year, month, day, Unix day or None): the same table is applied in every crate that has
    // its own calendar helper.
    const VECTORS: [(i64, i64, i64, Option<i64>); 20] = [
        (1970, 1, 1, Some(0)),
        (2000, 2, 29, Some(11_016)),
        (2024, 2, 29, Some(19_782)),
        (2026, 11, 15, Some(20_772)),
        (9999, 12, 31, Some(2_932_896)),
        (2023, 2, 29, None),
        (2100, 2, 29, None),
        (2026, 4, 31, None),
        (2026, 6, 31, None),
        (2026, 9, 31, None),
        (2026, 1, 32, None),
        (2026, 1, 0, None),
        (2026, 0, 1, None),
        (2026, 13, 1, None),
        (-1, 1, 1, None),
        (1969, 12, 31, None),
        (10_000, 1, 1, None),
        (i64::MAX, 1, 1, None),
        (i64::MIN, 1, 1, None),
        (2026, i64::MAX, 1, None),
    ];

    // REQ: OA-TFMS-030
    #[test]
    fn impossible_dates_and_years_out_of_range_are_refused() {
        for (y, m, d, want) in VECTORS {
            assert_eq!(days_from_civil(y, m, d), want, "{y}-{m}-{d}");
        }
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
