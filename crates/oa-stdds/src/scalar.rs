//! Strict scalar parsers for STDDS text values. Pure functions (crate class shell); allocate nothing.
//! Every parser returns `None` for anything it does not fully understand: no defaults, no
//! partial reads, and no trimming here (the record walker trims element text before calling).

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

/// Strict ISO-8601 UTC timestamp `YYYY-MM-DDThh:mm:ss[.f{1,9}]Z` (or `+00:00`) as Unix milliseconds. The
/// designator must be `Z` or `+00:00` (no other offsets), the date must exist, the year is 1970 to 9999, the
/// second is 0 to 59 (no leap second), and a fraction finer than a millisecond is rounded half up
/// on its fourth digit (as [`parse_scaled`] rounds), carrying into the second, minute and day.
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
        // The fourth digit decides the rounding; the milliseconds may reach 1000, which the
        // sum below carries into the second.
        if s.get(start + 3).is_some_and(|b| (b'5'..=b'9').contains(b)) {
            ms += 1;
        }
    }
    // The designator is `Z`, or the zero offset `+00:00`; any other offset is refused.
    let tail = s.get(at..)?;
    if tail != b"Z" && tail != b"+00:00" {
        return None;
    }
    let days = days_from_civil(year, mon, day)?;
    Some(((days * 24 + hour) * 60 + min) * 60_000 + sec * 1000 + ms)
}

/// Why a decimal was refused: not a decimal at all, or a decimal too large for the parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaledError {
    Syntax,
    Range,
}

/// A decimal split at `scale` fraction digits: the sign, the magnitude truncated to `scale`
/// digits, and what was cut off, so a bound can be compared with the unrounded value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScaledParts {
    pub neg: bool,
    /// The magnitude in units of `10^-scale`, truncated.
    pub mag: i64,
    /// Some digit past `scale` is not zero.
    pub rem_nonzero: bool,
    /// The first digit past `scale` is 5 or more (round half away from zero).
    pub round_up: bool,
}

impl ScaledParts {
    /// The value rounded half away from zero.
    pub fn rounded(&self) -> Option<i64> {
        let m = self.mag.checked_add(i64::from(self.round_up))?;
        Some(if self.neg { -m } else { m })
    }

    /// The exact (unrounded) value compared with the integer `bound` (same units).
    pub fn cmp_exact(&self, bound: i64) -> std::cmp::Ordering {
        use std::cmp::Ordering::{Equal, Greater, Less};
        if !self.neg {
            return match self.mag.cmp(&bound) {
                Equal if self.rem_nonzero => Greater,
                o => o,
            };
        }
        // value = -(mag + f), f in [0, 1).
        match (-self.mag).cmp(&bound) {
            Equal if self.rem_nonzero => Less,
            Greater => Greater,
            o => o,
        }
    }
}

/// Strict decimal `[-]digits[.digits]` split at `scale` fraction digits. At most 12 integer
/// digits and 24 fraction digits (a binary double printed in full has 17 or more); a longer one
/// is [`ScaledError::Range`] once every character has been checked as a digit. No sign `+`, no
/// exponent, no spaces.
pub fn scaled_parts(s: &[u8], scale: u32) -> Result<ScaledParts, ScaledError> {
    use ScaledError::{Range, Syntax};
    let (neg, body) = match s.split_first().ok_or(Syntax)? {
        (b'-', rest) => (true, rest),
        _ => (false, s),
    };
    let (int, frac) = match body.iter().position(|&b| b == b'.') {
        Some(p) => (
            body.get(..p).ok_or(Syntax)?,
            body.get(p + 1..).ok_or(Syntax)?,
        ),
        None => (body, &[][..]),
    };
    if int.is_empty() || (body.contains(&b'.') && frac.is_empty()) {
        return Err(Syntax);
    }
    if int.iter().chain(frac).any(|b| !b.is_ascii_digit()) {
        return Err(Syntax);
    }
    if int.len() > 12 || frac.len() > 24 {
        return Err(Range);
    }
    let mut v: i64 = 0;
    for &b in int {
        v = v
            .checked_mul(10)
            .and_then(|x| x.checked_add(i64::from(b - b'0')))
            .ok_or(Range)?;
    }
    let (mut round_up, mut rem_nonzero) = (false, false);
    for (i, &b) in frac.iter().enumerate() {
        if (i as u32) < scale {
            v = v
                .checked_mul(10)
                .and_then(|x| x.checked_add(i64::from(b - b'0')))
                .ok_or(Range)?;
        } else {
            if i as u32 == scale {
                round_up = b >= b'5';
            }
            rem_nonzero |= b != b'0';
        }
    }
    for _ in frac.len()..scale as usize {
        v = v.checked_mul(10).ok_or(Range)?;
    }
    Ok(ScaledParts {
        neg,
        mag: v,
        rem_nonzero,
        round_up,
    })
}

/// Strict decimal `[-]digits[.digits]` scaled by `10^scale` and rounded half away from zero.
/// Limits as [`scaled_parts`]; `None` for any refusal.
pub fn parse_scaled(s: &[u8], scale: u32) -> Option<i64> {
    scaled_parts(s, scale).ok()?.rounded()
}

/// A signed decimal integer: digits with an optional leading `-`, no fraction, no `+`, no
/// leading zero beyond a single `0`, no `-0`, at most 12 digits (more is
/// [`ScaledError::Range`]).
pub fn parse_int(s: &[u8]) -> Result<i64, ScaledError> {
    let (neg, digits) = match s.split_first().ok_or(ScaledError::Syntax)? {
        (b'-', rest) => (true, rest),
        _ => (false, s),
    };
    if digits.is_empty()
        || digits.iter().any(|b| !b.is_ascii_digit())
        || (digits.len() > 1 && digits.first() == Some(&b'0'))
        || (neg && digits == b"0")
    {
        return Err(ScaledError::Syntax);
    }
    if digits.len() > 12 {
        return Err(ScaledError::Range);
    }
    let mut v = 0i64;
    for &b in digits {
        v = v * 10 + i64::from(b - b'0');
    }
    Ok(if neg { -v } else { v })
}

/// An unsigned decimal integer, digits only, at most `max_digits` of them, no leading zero
/// beyond a single `0`.
pub fn parse_uint(s: &[u8], max_digits: usize) -> Option<u64> {
    if s.is_empty()
        || s.len() > max_digits
        || max_digits > 19
        || (s.len() > 1 && s.first() == Some(&b'0'))
    {
        return None;
    }
    let mut v: u64 = 0;
    for &b in s {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(v)
}

/// A transponder code: exactly four octal digits, kept as the digits read as a decimal number
/// (code 1200 is 1200, not 640).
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

/// A Mode S aircraft address: exactly 6 hexadecimal digits (either case) as a 24-bit number. A
/// shorter text is refused, not padded: an address read from its low digits could be a different
/// aircraft's.
pub fn parse_hex24(s: &[u8]) -> Option<u32> {
    if s.len() != 6 {
        return None;
    }
    let mut v = 0u32;
    for &b in s {
        v = (v << 4) | char::from(b).to_digit(16)?;
    }
    Some(v)
}

/// Copies `s` into a zero-padded array when it is 1 to `N` ASCII letters, digits or the
/// characters in `extra`.
pub fn parse_code<const N: usize>(s: &[u8], extra: &[u8]) -> Option<[u8; N]> {
    if s.is_empty() || s.len() > N {
        return None;
    }
    let mut out = [0u8; N];
    for (o, &b) in out.iter_mut().zip(s) {
        if !(b.is_ascii_alphanumeric() || extra.contains(&b)) {
            return None;
        }
        *o = b;
    }
    Some(out)
}

/// `s` without leading and trailing ASCII whitespace.
pub fn trim(s: &[u8]) -> &[u8] {
    let mut a = 0;
    let mut b = s.len();
    while a < b && s.get(a).is_some_and(u8::is_ascii_whitespace) {
        a += 1;
    }
    while b > a && s.get(b - 1).is_some_and(u8::is_ascii_whitespace) {
        b -= 1;
    }
    s.get(a..b).unwrap_or(&[])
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

    // REQ: OA-STD-021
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
