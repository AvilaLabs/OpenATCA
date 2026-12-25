//! What the runtime holds of the host notices, as bytes (OA-REG-152). Every type is taken apart
//! with no `..`.

use oa_field_codec::{CodecError, Dec, Enc};

use super::HostFaults;
use crate::state_column::{option_decode, option_encode};

fn shown_encode(enc: &mut Enc, shown: Option<i64>) {
    option_encode(enc, shown, Enc::i64);
}

fn shown_decode(dec: &mut Dec<'_>) -> Result<Option<i64>, CodecError> {
    option_decode(dec, Dec::i64)
}

/// A value and the engine time of the first frame that showed it.
fn pair_encode<T>(enc: &mut Enc, value: Option<(T, Option<i64>)>, one: fn(&mut Enc, T)) {
    option_encode(enc, value, |e, (value, shown)| {
        one(e, value);
        shown_encode(e, shown);
    });
}

fn pair_decode<'a, T>(
    dec: &mut Dec<'a>,
    one: fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<Option<(T, Option<i64>)>, CodecError> {
    option_decode(dec, |d| Ok((one(d)?, shown_decode(d)?)))
}

/// A flag and, beside it in the same byte, whether a count of minutes follows: with none the bytes
/// are those of the flag alone.
pub(crate) fn flag_and_minutes_encode(enc: &mut Enc, flag: bool, minutes: u64) {
    enc.u8(u8::from(flag) | u8::from(minutes > 0) << 1);
    if minutes > 0 {
        enc.u64(minutes);
    }
}

/// What [`flag_and_minutes_encode`] wrote.
pub(crate) fn flag_and_minutes_decode(dec: &mut Dec<'_>) -> Result<(bool, u64), CodecError> {
    let byte = dec.u8()?;
    if byte > 3 {
        return Err(CodecError::BadValue("flag"));
    }
    let minutes = if byte & 2 == 0 { 0 } else { dec.u64()? };
    Ok((byte & 1 != 0, minutes))
}

/// Appends the notices.
pub(crate) fn host_faults_encode(faults: &HostFaults, enc: &mut Enc) {
    let HostFaults {
        restarted,
        clock,
        late,
        no_supervisor,
        no_standby,
        without,
        lacking,
        chain_left,
        number_past,
        next_file,
        state_old,
        too_large,
    } = *faults;
    option_encode(enc, restarted, |e, (absent, at_most, shown)| {
        e.i64(absent);
        e.bool(at_most);
        shown_encode(e, shown);
    });
    pair_encode(enc, clock, Enc::i64);
    option_encode(enc, late, Enc::u64);
    enc.bool(no_supervisor);
    enc.bool(no_standby);
    option_encode(enc, without, shown_encode);
    option_encode(enc, lacking, shown_encode);
    pair_encode(enc, chain_left, Enc::i64);
    enc.u64(number_past);
    flag_and_minutes_encode(enc, next_file, state_old);
    pair_encode(enc, too_large, Enc::u64);
}

/// The notices [`host_faults_encode`] wrote.
pub(crate) fn host_faults_decode(dec: &mut Dec<'_>) -> Result<HostFaults, CodecError> {
    let restarted = option_decode(dec, |d| Ok((d.i64()?, d.bool()?, shown_decode(d)?)))?;
    let clock = pair_decode(dec, Dec::i64)?;
    let late = option_decode(dec, Dec::u64)?;
    let (no_supervisor, no_standby) = (dec.bool()?, dec.bool()?);
    let without = option_decode(dec, shown_decode)?;
    let lacking = option_decode(dec, shown_decode)?;
    let chain_left = pair_decode(dec, Dec::i64)?;
    let number_past = dec.u64()?;
    let (next_file, state_old) = flag_and_minutes_decode(dec)?;
    Ok(HostFaults {
        restarted,
        clock,
        late,
        no_supervisor,
        no_standby,
        without,
        lacking,
        chain_left,
        number_past,
        next_file,
        state_old,
        too_large: pair_decode(dec, Dec::u64)?,
    })
}
