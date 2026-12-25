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
    enc.bool(next_file);
    pair_encode(enc, too_large, Enc::u64);
}

/// The notices [`host_faults_encode`] wrote.
pub(crate) fn host_faults_decode(dec: &mut Dec<'_>) -> Result<HostFaults, CodecError> {
    Ok(HostFaults {
        restarted: option_decode(dec, |d| Ok((d.i64()?, d.bool()?, shown_decode(d)?)))?,
        clock: pair_decode(dec, Dec::i64)?,
        late: option_decode(dec, Dec::u64)?,
        no_supervisor: dec.bool()?,
        no_standby: dec.bool()?,
        without: option_decode(dec, shown_decode)?,
        lacking: option_decode(dec, shown_decode)?,
        chain_left: pair_decode(dec, Dec::i64)?,
        number_past: dec.u64()?,
        next_file: dec.bool()?,
        too_large: pair_decode(dec, Dec::u64)?,
    })
}
