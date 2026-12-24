//! The one copy of the column helpers of this crate's state bytes, shared by `flight/state.rs`,
//! `route/state.rs` and `runtime/state_part.rs`.

use core::ops::RangeInclusive;

use oa_field_codec::{CodecError, Dec, Enc};

/// Writes `column`: its length, then each value.
pub(crate) fn column_encode<T: Copy>(enc: &mut Enc, column: &[T], one: impl Fn(&mut Enc, T)) {
    enc.usize(column.len());
    for value in column {
        one(enc, *value);
    }
}

/// Reads a column into `into`, in the room `into` already has: a length outside `allowed` is
/// refused as `field`.
pub(crate) fn column_decode<'a, T>(
    dec: &mut Dec<'a>,
    into: &mut Vec<T>,
    allowed: RangeInclusive<usize>,
    field: &'static str,
    one: impl Fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<(), CodecError> {
    let len = dec.usize()?;
    if !allowed.contains(&len) {
        return Err(CodecError::BadValue(field));
    }
    into.clear();
    for _ in 0..len {
        into.push(one(dec)?);
    }
    Ok(())
}

/// The most bytes one text of the state may hold.
const MAX_TEXT: usize = 65_536;

/// Writes `text`: its length in bytes, then the bytes.
pub(crate) fn text_encode(enc: &mut Enc, text: &str) {
    enc.usize(text.len());
    enc.raw(text.as_bytes());
}

/// The text [`text_encode`] wrote.
pub(crate) fn text_decode(dec: &mut Dec<'_>) -> Result<String, CodecError> {
    let len = dec.usize()?;
    if len > MAX_TEXT {
        return Err(CodecError::BadValue("text length"));
    }
    String::from_utf8(dec.rest(len)?.to_vec()).map_err(|_| CodecError::BadValue("text"))
}

/// Writes whether `value` is there and, when it is, the value.
pub(crate) fn option_encode<T>(enc: &mut Enc, value: Option<T>, one: impl FnOnce(&mut Enc, T)) {
    enc.bool(value.is_some());
    if let Some(value) = value {
        one(enc, value);
    }
}

/// What [`option_encode`] wrote.
pub(crate) fn option_decode<'a, T>(
    dec: &mut Dec<'a>,
    one: impl FnOnce(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<Option<T>, CodecError> {
    if dec.bool()? {
        one(dec).map(Some)
    } else {
        Ok(None)
    }
}
