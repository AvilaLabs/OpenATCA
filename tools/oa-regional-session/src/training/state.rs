//! The session's mode as bytes (OA-REG-152). The reader's run has chosen the same mode.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{SessionMode, SessionState};

/// Appends the mode, whether it was chosen and whether a cutoff was taken.
pub(crate) fn session_state_encode(state: &SessionState, enc: &mut Enc) {
    let SessionState {
        mode,
        chosen,
        running,
    } = *state;
    enc.bool(mode == SessionMode::Training);
    enc.bool(chosen);
    enc.bool(running);
}

/// Reads into `state`, as the reader's run chose it, what [`session_state_encode`] wrote.
pub(crate) fn session_state_decode(
    state: &mut SessionState,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(
        dec.bool()? == (state.mode == SessionMode::Training),
        "session.mode",
    )?;
    state.chosen = dec.bool()?;
    state.running = dec.bool()?;
    Ok(())
}
