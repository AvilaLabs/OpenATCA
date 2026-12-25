//! What only a session with radar fusion holds (OA-REG-158): its radars, the position check on
//! them and the record of its key changes.

use super::*;

/// Appends whether the session has radar and, with it, that state.
pub(super) fn radar_encode(s: &Surveillance, enc: &mut Enc) -> Result<(), &'static str> {
    let radar = s.tracks.radar();
    enc.bool(radar.is_some());
    if let Some(radar) = radar {
        radar.state_encode(enc)?;
    }
    // Attached with the radar, and only then.
    if let Some(check) = s.adsb_check.as_deref() {
        check.state_encode(enc);
    }
    s.key_renames.state_encode(enc);
    Ok(())
}

/// Reads what [`radar_encode`] wrote into a surveillance given the same radars, or none.
pub(super) fn radar_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.bool()? == s.tracks.radar().is_some(), "radar")?;
    if let Some(radar) = s.tracks.radar_mut() {
        radar.state_decode(dec)?;
    }
    if let Some(check) = s.adsb_check.as_deref_mut() {
        check.state_decode(dec)?;
    }
    s.key_renames.state_decode(dec)
}
