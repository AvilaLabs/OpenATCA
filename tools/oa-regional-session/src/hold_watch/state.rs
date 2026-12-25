//! The watch of the holds' times to their fixes, as bytes (OA-REG-152). Every type is taken apart
//! with no `..`.

use oa_field_codec::{CodecError, Dec, Enc};

use super::{HoldWatch, Watched};
use crate::hold_fix_time::FixTime;
use crate::state_column::{column_decode, option_decode, option_encode};
use oa_hold::MAX_HOLDS;

/// The reasons a time to a fix is not known.
const WHY: [&str; 5] = [
    "NOT ON ROUTE",
    "TRACK OLD",
    "NO SPEED",
    "NO ROUTE",
    "NO TRACK",
];

/// `Err` when the reason is none of [`WHY`], which has no bytes.
fn time_encode(enc: &mut Enc, time: FixTime) -> Result<(), ()> {
    let (tag, value) = match time {
        FixTime::Along(ms) => (0, ms),
        FixTime::NotBefore(ms) => (1, ms),
        FixTime::NotAhead => (2, 0),
        FixTime::AtFix => (3, 0),
        FixTime::Unknown(why) => {
            let at = WHY.iter().position(|known| *known == why).ok_or(())?;
            (4, i64::try_from(at).map_err(|_| ())?)
        }
    };
    enc.u8(tag);
    enc.i64(value);
    Ok(())
}

fn time_decode(dec: &mut Dec<'_>) -> Result<FixTime, CodecError> {
    let tag = dec.u8()?;
    let value = dec.i64()?;
    Ok(match tag {
        0 => FixTime::Along(value),
        1 => FixTime::NotBefore(value),
        2 => FixTime::NotAhead,
        3 => FixTime::AtFix,
        4 => FixTime::Unknown(
            usize::try_from(value)
                .ok()
                .and_then(|at| WHY.get(at))
                .ok_or(CodecError::BadValue("holds.watch"))?,
        ),
        _ => return Err(CodecError::UnknownTag("fix time", tag)),
    })
}

fn row_decode(dec: &mut Dec<'_>) -> Result<Watched, CodecError> {
    Ok(Watched {
        handle: dec.u64()?,
        fix: dec.arr()?,
        time: time_decode(dec)?,
        known_ms: option_decode(dec, Dec::i64)?,
        told: dec.u64()?,
        reached: dec.bool()?,
    })
}

/// Appends the watch. `Err` when a row holds a reason that has no bytes.
pub(crate) fn hold_watch_encode(watch: &HoldWatch, enc: &mut Enc) -> Result<(), ()> {
    let HoldWatch { rows, begun } = watch;
    enc.usize(rows.len());
    for row in rows {
        let Watched {
            handle,
            fix,
            time,
            known_ms,
            told,
            reached,
        } = row;
        enc.u64(*handle);
        enc.raw(fix);
        time_encode(enc, *time)?;
        option_encode(enc, *known_ms, Enc::i64);
        enc.u64(*told);
        enc.bool(*reached);
    }
    enc.u64(*begun);
    Ok(())
}

/// Reads into `watch` what [`hold_watch_encode`] wrote.
pub(crate) fn hold_watch_decode(
    watch: &mut HoldWatch,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    column_decode(
        dec,
        &mut watch.rows,
        0..=MAX_HOLDS,
        "holds.watch",
        row_decode,
    )?;
    watch.begun = dec.u64()?;
    Ok(())
}
