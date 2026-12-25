//! The list of commands refused after their record, as bytes (OA-REG-152): a session that goes on
//! from a state does not replay the log that would build it again. Every type is taken apart with
//! no `..`. Shell.

use oa_field_codec::{CodecError, Dec, Enc};

use super::{Awaiting, Unapplied, UnappliedList, Why, AWAITING_MAX, MAX_LISTED};
use crate::state_column::{column_decode, text_decode, text_encode, MAX_ENTRY_TEXT};

fn unapplied_row_encode(enc: &mut Enc, row: &Unapplied) {
    let Unapplied {
        sequence,
        command,
        position,
        why,
    } = row;
    enc.u64(*sequence);
    text_encode(enc, command);
    enc.u64(*position);
    match why {
        Why::Refused(reason) => {
            enc.u8(0);
            text_encode(enc, reason);
        }
        Why::NoOutcome => enc.u8(1),
    }
}

fn unapplied_row_decode(dec: &mut Dec<'_>) -> Result<Unapplied, CodecError> {
    Ok(Unapplied {
        sequence: dec.u64()?,
        command: text_decode(dec, MAX_ENTRY_TEXT, "command")?,
        position: dec.u64()?,
        why: match dec.u8()? {
            0 => Why::Refused(text_decode(dec, MAX_ENTRY_TEXT, "reason")?),
            1 => Why::NoOutcome,
            tag => return Err(CodecError::UnknownTag("unapplied", tag)),
        },
    })
}

fn awaiting_encode(enc: &mut Enc, row: &Awaiting) {
    let Awaiting {
        ticket,
        command,
        position,
        reason,
    } = row;
    enc.u64(*ticket);
    text_encode(enc, command);
    enc.u64(*position);
    text_encode(enc, reason);
}

fn awaiting_decode(dec: &mut Dec<'_>) -> Result<Awaiting, CodecError> {
    Ok(Awaiting {
        ticket: dec.u64()?,
        command: text_decode(dec, MAX_ENTRY_TEXT, "command")?,
        position: dec.u64()?,
        reason: text_decode(dec, MAX_ENTRY_TEXT, "reason")?,
    })
}

/// Appends the list.
pub(crate) fn unapplied_encode(list: &UnappliedList, enc: &mut Enc) {
    let UnappliedList {
        refused,
        omitted,
        awaiting,
    } = list;
    enc.usize(refused.len());
    for row in refused {
        unapplied_row_encode(enc, row);
    }
    enc.u64(*omitted);
    enc.usize(awaiting.len());
    for row in awaiting {
        awaiting_encode(enc, row);
    }
}

/// Reads into `list` what [`unapplied_encode`] wrote, in the room `list` has.
pub(crate) fn unapplied_decode(
    list: &mut UnappliedList,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let refused = dec.usize()?;
    if refused > MAX_LISTED {
        return Err(CodecError::BadValue("pending_entries.unapplied"));
    }
    list.refused.clear();
    for _ in 0..refused {
        list.refused.push_back(unapplied_row_decode(dec)?);
    }
    list.omitted = dec.u64()?;
    column_decode(
        dec,
        &mut list.awaiting,
        0..=AWAITING_MAX,
        "pending_entries.unapplied",
        awaiting_decode,
    )
}
