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
