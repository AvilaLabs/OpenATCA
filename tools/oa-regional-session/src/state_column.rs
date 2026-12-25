//! The one copy of the column helpers of this crate's state bytes, shared by `flight/state.rs`,
//! `route/state.rs`, `runtime/state_part.rs` and the parts of the surveillance.

use core::ops::RangeInclusive;
use std::collections::BTreeMap;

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

/// The most bytes of one text: a strip line or a label.
pub(crate) const MAX_STRIP_TEXT: usize = 4096;

/// The most bytes of one text a controller's entry or the console holds.
pub(crate) const MAX_ENTRY_TEXT: usize = 65_536;

/// Writes `text`: its length in bytes, then the bytes.
pub(crate) fn text_encode(enc: &mut Enc, text: &str) {
    enc.usize(text.len());
    enc.raw(text.as_bytes());
}

/// The text [`text_encode`] wrote, of at most `max` bytes; else refused as `field`.
pub(crate) fn text_decode(
    dec: &mut Dec<'_>,
    max: usize,
    field: &'static str,
) -> Result<String, CodecError> {
    let len = dec.len(max, field)?;
    let bytes = dec.rest(len)?.to_vec();
    String::from_utf8(bytes).map_err(|_| CodecError::BadValue(field))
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

/// Writes a map in the order of its keys: its length, then each entry.
pub(crate) fn map_encode<K, V>(
    enc: &mut Enc,
    map: &BTreeMap<K, V>,
    one: impl Fn(&mut Enc, &K, &V),
) {
    enc.usize(map.len());
    for (key, value) in map {
        one(enc, key, value);
    }
}

/// Reads a map of at most `max` entries in place of what `into` holds; a longer one, or a key
/// twice, is refused as `field`.
pub(crate) fn map_decode<'a, K: Ord, V>(
    dec: &mut Dec<'a>,
    into: &mut BTreeMap<K, V>,
    max: usize,
    field: &'static str,
    one: impl Fn(&mut Dec<'a>) -> Result<(K, V), CodecError>,
) -> Result<(), CodecError> {
    into.clear();
    for _ in 0..dec.len(max, field)? {
        let (key, value) = one(dec)?;
        if into.insert(key, value).is_some() {
            return Err(CodecError::BadValue(field));
        }
    }
    Ok(())
}
