//! What the scope holds of a runway pairing between frames (OA-REG-155): the ghosts' marks and the
//! status text, which a redraw of the controls publishes again. The pairing itself is the
//! runtime's ([`crate::crda_session::CrdaSession`]).

use super::*;
use oa_display::core::crda_ghosts::MAX_GHOSTS;

/// The longest status text written, in bytes.
const STATUS_BYTES_MAX: usize = 4096;

/// Appends whether the session pairs runways and, with it, what is drawn of it.
pub(super) fn pairing_encode(s: &Surveillance, enc: &mut Enc) {
    let crda = s.crda.as_deref();
    enc.bool(crda.is_some());
    let Some(CrdaDraw { marks, status }) = crda else {
        return;
    };
    enc.usize(marks.len());
    for &(lat_e7, lon_e7, address) in marks {
        enc.i32(lat_e7);
        enc.i32(lon_e7);
        enc.u32(address);
    }
    enc.bool(status.is_some());
    if let Some(text) = status {
        enc.usize(text.len());
        enc.raw(text.as_bytes());
    }
}

/// Reads what [`pairing_encode`] wrote into a surveillance that pairs runways, or does not.
pub(super) fn pairing_decode(s: &mut Surveillance, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.bool()? == s.crda.is_some(), "runway pairing")?;
    let Some(CrdaDraw { marks, status }) = s.crda.as_deref_mut() else {
        return Ok(());
    };
    marks.clear();
    for _ in 0..dec.len(MAX_GHOSTS, "crda.marks")? {
        marks.push((dec.i32()?, dec.i32()?, dec.u32()?));
    }
    *status = if dec.bool()? {
        let len = dec.len(STATUS_BYTES_MAX, "crda.status")?;
        let text = core::str::from_utf8(dec.rest(len)?);
        Some(
            text.map_err(|_| CodecError::BadValue("crda.status"))?
                .to_owned(),
        )
    } else {
        None
    };
    Ok(())
}

/// The marks and the status text drawn of the pairing, for a test.
#[cfg(test)]
pub(crate) fn test_pairing_drawn(s: &Surveillance) -> Option<String> {
    let crda = s.crda.as_deref()?;
    Some(format!("{:?} {:?}", crda.marks, crda.status))
}
