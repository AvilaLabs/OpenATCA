//! Strict scalar parsers for FIXM attribute and text values. Core (pure); allocate nothing.
//! Every parser returns `None` for anything it does not fully understand: no trimming, no
//! defaults, no partial reads.

/// Days since 1970-01-01 of a proleptic Gregorian date (Hinnant's `days_from_civil`), for years 1970
/// to 9999 and dates that exist; `None` for any other year, month or day.
fn days_from_civil(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1970..=9999).contains(&y) {
        return None;
    }
    oa_time_window::days_from_civil(y, m, d)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    oa_time_window::days_in_month(y, m).unwrap_or(if is_leap(y) { 29 } else { 28 })
}

fn is_leap(y: i64) -> bool {
    oa_time_window::is_leap_year(y)
}

/// Strict ISO-8601 UTC timestamp `YYYY-MM-DDThh:mm:ss[.f{1,9}]Z` as Unix milliseconds. The
/// designator must be `Z` (no offsets), the date must exist, the year is 1970 to 9999, the
/// second is 0 to 59 (no leap second), and a fraction finer than a millisecond is truncated.
pub fn parse_iso_ms(s: &[u8]) -> Option<i64> {
    let p = oa_time_window::parse_iso_prefix(s).ok()?;
    let (year, mon, day, hour, min, sec) = (p.year, p.month, p.day, p.hour, p.minute, p.second);
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&mon)
        || day < 1
        || day > days_in_month(year, mon)
        || hour > 23
        || min > 59
        || sec > 59
    {
        return None;
    }
    let mut ms = 0i64;
    let mut at = 19;
    if s.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        while s.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        let n = at - start;
        if n == 0 || n > 9 {
            return None;
        }
        let mut scale = 100;
        for &b in s.get(start..start + n.min(3))? {
            ms += i64::from(b - b'0') * scale;
            scale /= 10;
        }
    }
    if s.get(at) != Some(&b'Z') || at + 1 != s.len() {
        return None;
    }
    let days = days_from_civil(year, mon, day)?;
    Some(((days * 24 + hour) * 60 + min) * 60_000 + sec * 1000 + ms)
}

/// Strict decimal `[-]digits[.digits]` scaled by `10^scale` and rounded half away from zero.
/// At most 12 integer digits and 12 fraction digits; no sign `+`, no exponent, no spaces.
pub fn parse_scaled(s: &[u8], scale: u32) -> Option<i64> {
    oa_xml::parse_scaled_decimal(s, scale, 12)
}

/// `v * num / den` rounded half away from zero (`den` positive).
pub fn rescale(v: i64, num: i64, den: i64) -> Option<i64> {
    let p = v.checked_mul(num)?;
    let half = den / 2;
    let r = if p >= 0 {
        p.checked_add(half)?
    } else {
        p.checked_sub(half)?
    };
    Some(r / den)
}

/// A UUID in its 8-4-4-4-12 hexadecimal form as a 128-bit number (either letter case).
pub fn parse_uuid(s: &[u8]) -> Option<u128> {
    oa_xml::parse_uuid_u128(s)
}

/// An unsigned decimal integer, digits only, at most `max_digits` of them.
pub fn parse_uint(s: &[u8], max_digits: usize) -> Option<u64> {
    oa_xml::parse_ascii_uint(s, max_digits)
}

/// A transponder code: exactly four octal digits, kept as the digits read as a decimal number.
pub fn parse_beacon(s: &[u8]) -> Option<u16> {
    if s.len() != 4 || s.iter().any(|b| !(b'0'..=b'7').contains(b)) {
        return None;
    }
    let mut v = 0u16;
    for &b in s {
        v = v * 10 + u16::from(b - b'0');
    }
    Some(v)
}

/// A 24-bit ICAO (Mode S) aircraft address: exactly six hexadecimal digits (either case), not
/// all zero (address 0 is no aircraft).
pub fn parse_hex24(s: &[u8]) -> Option<u32> {
    if s.len() != 6 {
        return None;
    }
    let mut v = 0u32;
    for &b in s {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        v = v << 4 | u32::from(d);
    }
    (v != 0).then_some(v)
}

/// Copies `s` into a zero-padded array when it is 1 to `N` ASCII letters, digits or the
/// characters in `extra`.
pub fn parse_code<const N: usize>(s: &[u8], extra: &[u8]) -> Option<[u8; N]> {
    oa_xml::parse_ascii_code(s, extra)
}

/// `s` without leading and trailing ASCII whitespace.
pub fn trim(s: &[u8]) -> &[u8] {
    oa_xml::trim_ascii(s)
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

    // REQ: OA-FIXM-021
    #[test]
    fn impossible_dates_and_years_out_of_range_are_refused() {
        for (y, m, d, want) in VECTORS {
            assert_eq!(days_from_civil(y, m, d), want, "{y}-{m}-{d}");
        }
        assert_eq!(parse_iso_ms(b"2026-02-29T00:00:00Z"), None);
        assert_eq!(parse_iso_ms(b"2026-04-31T00:00:00Z"), None);
        assert_eq!(parse_iso_ms(b"2026-11-15T24:00:00Z"), None);
        assert_eq!(parse_iso_ms(b"1969-12-31T23:59:59Z"), None);
        assert_eq!(
            parse_iso_ms(b"2026-11-15T00:00:00Z"),
            Some(20_772 * 86_400_000)
        );
    }
}
