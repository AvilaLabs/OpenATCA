//! The controls that ended, as bytes (OA-REG-153): the records held, with any whose end is not yet
//! on the audit chain, and the two counts the strip shows. Slots past the number held are not
//! written.

use crate::alert_control::{
    AlertControlKind, EndAudit, EndReason, EndedControl, EndedControls, PairEnd,
};
use oa_field_codec::{CodecError, Dec, Enc};
use oa_safety::inhibit::table::{
    emergency_ack_ended_decode, emergency_ack_ended_encode, track_ended_decode, track_ended_encode,
};

const KINDS: [AlertControlKind; 7] = [
    AlertControlKind::Pair,
    AlertControlKind::Group,
    AlertControlKind::Area,
    AlertControlKind::Terrain,
    AlertControlKind::TerrainAircraft,
    AlertControlKind::TerrainAll,
    AlertControlKind::Emergency,
];

const REASONS: [EndReason; 3] = [
    EndReason::Expired,
    EndReason::TrackLost,
    EndReason::AlertClosed,
];

/// Appends the record of the controls that ended.
pub(crate) fn ended_encode(ended: &EndedControls, enc: &mut Enc) {
    let EndedControls {
        items: _,
        len: _,
        audit_failed,
        audit_lost,
    } = ended;
    enc.usize(ended.items().len());
    for control in ended.items() {
        let EndedControl {
            kind,
            id,
            end_ns,
            audit,
        } = control;
        enc.u8(*kind as u8);
        enc.u32(*id);
        enc.i64(*end_ns);
        audit_encode(audit.as_ref(), enc);
    }
    enc.u16(*audit_failed);
    enc.u32(*audit_lost);
}

/// Reads what [`ended_encode`] wrote into an empty record.
pub(crate) fn ended_decode(ended: &mut EndedControls, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let len = dec.len(ended.items.len(), "ended.items")?;
    for slot in ended.items.iter_mut().take(len) {
        let tag = dec.u8()?;
        let kind = KINDS.get(usize::from(tag)).copied();
        *slot = EndedControl {
            kind: kind.ok_or(CodecError::UnknownTag("ended.kind", tag))?,
            id: dec.u32()?,
            end_ns: dec.i64()?,
            audit: audit_decode(dec)?,
        };
    }
    ended.len = u16::try_from(len).map_err(|_| CodecError::BadValue("ended.items"))?;
    ended.audit_failed = dec.u16()?;
    ended.audit_lost = dec.u32()?;
    Ok(())
}

/// The pending record of an end: 0 for none, then by what ended.
fn audit_encode(audit: Option<&EndAudit>, enc: &mut Enc) {
    match audit {
        None => enc.u8(0),
        Some(EndAudit::Pair(end)) => {
            enc.u8(1);
            let PairEnd {
                reason,
                principal,
                addr_a,
                addr_b,
                alert_start_ns,
                start_ns,
            } = end;
            enc.u8(*reason as u8);
            enc.u64(*principal);
            enc.u32(*addr_a);
            enc.u32(*addr_b);
            enc.i64(*alert_start_ns);
            enc.i64(*start_ns);
        }
        Some(EndAudit::Aircraft(end)) => {
            enc.u8(2);
            track_ended_encode(end, enc);
        }
        Some(EndAudit::Emergency(end)) => {
            enc.u8(3);
            emergency_ack_ended_encode(end, enc);
        }
    }
}

fn audit_decode(dec: &mut Dec<'_>) -> Result<Option<EndAudit>, CodecError> {
    Ok(match dec.u8()? {
        0 => None,
        1 => {
            let tag = dec.u8()?;
            let reason = REASONS.get(usize::from(tag)).copied();
            Some(EndAudit::Pair(PairEnd {
                reason: reason.ok_or(CodecError::UnknownTag("ended.reason", tag))?,
                principal: dec.u64()?,
                addr_a: dec.u32()?,
                addr_b: dec.u32()?,
                alert_start_ns: dec.i64()?,
                start_ns: dec.i64()?,
            }))
        }
        2 => Some(EndAudit::Aircraft(track_ended_decode(dec)?)),
        3 => Some(EndAudit::Emergency(emergency_ack_ended_decode(dec)?)),
        tag => return Err(CodecError::UnknownTag("ended.audit", tag)),
    })
}

#[cfg(test)]
#[path = "ended_tests.rs"]
mod tests;
