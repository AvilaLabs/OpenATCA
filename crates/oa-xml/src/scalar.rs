//! Bounded lexical primitives shared by the XML protocol adapters.

/// Parses an unsigned decimal integer with a caller-selected maximum digit count.
pub fn parse_ascii_uint(input: &[u8], max_digits: usize) -> Option<u64> {
    if input.is_empty() || input.len() > max_digits || max_digits > 19 {
        return None;
    }
    let mut value = 0u64;
    for &byte in input {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

/// Parses the standard 8-4-4-4-12 hexadecimal UUID spelling to its numeric value.
pub fn parse_uuid_u128(input: &[u8]) -> Option<u128> {
    if input.len() != 36 {
        return None;
    }
    let mut value = 0u128;
    for (index, &byte) in input.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if byte != b'-' {
                return None;
            }
            continue;
        }
        value = (value << 4) | u128::from(char::from(byte).to_digit(16)?);
    }
    Some(value)
}

/// Copies a nonempty ASCII code to a zero-padded fixed-width array.
pub fn parse_ascii_code<const N: usize>(input: &[u8], extra: &[u8]) -> Option<[u8; N]> {
    if input.is_empty() || input.len() > N {
        return None;
    }
    let mut output = [0u8; N];
    for (slot, &byte) in output.iter_mut().zip(input) {
        if !(byte.is_ascii_alphanumeric() || extra.contains(&byte)) {
            return None;
        }
        *slot = byte;
    }
    Some(output)
}

/// Trims leading and trailing ASCII whitespace.
pub fn trim_ascii(input: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = input.len();
    while start < end && input.get(start).is_some_and(u8::is_ascii_whitespace) {
        start += 1;
    }
    while end > start && input.get(end - 1).is_some_and(u8::is_ascii_whitespace) {
        end -= 1;
    }
    input.get(start..end).unwrap_or(&[])
}

/// Parses strict decimal `[-]digits[.digits]`, scaled by `10^scale` and rounded half away from
/// zero. Integer width is fixed at twelve digits; the caller selects a fraction limit up to 20.
pub fn parse_scaled_decimal(input: &[u8], scale: u32, max_fraction_digits: usize) -> Option<i64> {
    if max_fraction_digits > 20 {
        return None;
    }
    let (negative, body) = match input.split_first()? {
        (b'-', rest) => (true, rest),
        _ => (false, input),
    };
    let (integer, fraction) = match body.iter().position(|&byte| byte == b'.') {
        Some(point) => (body.get(..point)?, body.get(point + 1..)?),
        None => (body, &[][..]),
    };
    if integer.is_empty() || integer.len() > 12 || fraction.len() > max_fraction_digits {
        return None;
    }
    if body.contains(&b'.') && fraction.is_empty() {
        return None;
    }
    let mut value = 0i64;
    for &byte in integer {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
    }
    let mut round_up = false;
    for (index, &byte) in fraction.iter().enumerate() {
        if !byte.is_ascii_digit() {
            return None;
        }
        if (index as u32) < scale {
            value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
        } else if index as u32 == scale {
            round_up = byte >= b'5';
        }
    }
    for _ in fraction.len()..scale as usize {
        value = value.checked_mul(10)?;
    }
    if round_up {
        value = value.checked_add(1)?;
    }
    Some(if negative { -value } else { value })
}
