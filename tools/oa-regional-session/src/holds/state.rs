//! The session's holds as bytes (OA-REG-152): the table, the flight each number stands for and
//! the watch of the times to the fixes. Every type is taken apart with no `..`.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{flight_key_decode, flight_key_encode};
use oa_hold::{hold_table_decode, hold_table_encode, MAX_HOLDS};

use super::{Handle, HoldSession, HoldState, BLANK_HANDLE};
use crate::hold_watch::{hold_watch_decode, hold_watch_encode};

/// Appends the holds. `Err` when the watch holds what has no bytes.
pub(crate) fn hold_session_encode(session: &HoldSession, enc: &mut Enc) -> Result<(), ()> {
    let HoldSession { state, watch } = session;
    let HoldState {
        table,
        handles,
        len,
        next_handle,
    } = state;
    hold_table_encode(table, enc);
    enc.usize(*len);
    for Handle { handle, key, ident } in handles.iter().take(*len) {
        enc.u64(*handle);
        flight_key_encode(key, enc);
        enc.raw(ident);
    }
    enc.u64(*next_handle);
    hold_watch_encode(watch, enc)
}

/// Reads into `session`, made from the run's limits, what [`hold_session_encode`] wrote. After a
/// refusal the session is not to be used.
pub(crate) fn hold_session_decode(
    session: &mut HoldSession,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let state = &mut session.state;
    hold_table_decode(&mut state.table, dec)?;
    let len = dec.usize()?;
    refuse_unless(len <= MAX_HOLDS, "holds.handles")?;
    state.handles = [BLANK_HANDLE; MAX_HOLDS];
    state.len = len;
    let mut last = 0;
    for slot in state.handles.iter_mut().take(len) {
        let handle = dec.u64()?;
        // Ascending from 1, as the numbers are given.
        refuse_unless(handle > last, "holds.handles")?;
        last = handle;
        *slot = Handle {
            handle,
            key: flight_key_decode(dec)?,
            ident: dec.arr()?,
        };
    }
    state.next_handle = dec.u64()?;
    refuse_unless(state.next_handle > last, "holds.handles")?;
    hold_watch_decode(&mut session.watch, dec)
}
