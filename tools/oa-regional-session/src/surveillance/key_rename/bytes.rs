//! The record of the session's key changes as bytes (OA-REG-158). It holds at most
//! [`KEY_RENAME_LOG_MAX`] changes however long the session runs; more are counted.

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_safety::inhibit::ControlChange;

impl KeyRenames {
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let KeyRenames {
            log,
            frame_from,
            unlogged,
        } = self;
        enc.usize(log.len());
        for rename in log {
            rename_encode(rename, enc);
        }
        enc.usize(*frame_from);
        enc.u64(*unlogged);
    }

    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.log.clear();
        for _ in 0..dec.len(KEY_RENAME_LOG_MAX, "key_renames")? {
            self.log.push(rename_decode(dec)?);
        }
        self.frame_from = dec.usize()?;
        refuse_unless(self.frame_from <= self.log.len(), "key_renames.frame")?;
        self.unlogged = dec.u64()?;
        Ok(())
    }
}

fn rename_encode(rename: &KeyRename, enc: &mut Enc) {
    #[rustfmt::skip]
    let KeyRename {
        frame_ns, decided_ns, kind, old, new, ca_alerts, ca_start_ns, ca_joined, ca_self_pairs,
        msaw_alerts, msaw_start_ns, msaw_joined, controls, controls_removed, alerts,
        control_changes,
    } = rename;
    for at in [frame_ns, decided_ns, ca_start_ns, msaw_start_ns] {
        enc.i64(*at);
    }
    enc.u8(*kind);
    #[rustfmt::skip]
    let keys_and_counts = [old, new, ca_alerts, ca_joined, ca_self_pairs, msaw_alerts, msaw_joined,
        controls, controls_removed];
    for n in keys_and_counts {
        enc.u32(*n);
    }
    let AlertChanges {
        items,
        len,
        unlisted,
    } = alerts;
    for change in items {
        #[rustfmt::skip]
        let AlertChange {
            kind, addr_a_before, addr_b_before, addr_a_after, addr_b_after, start_before_ns,
            start_after_ns,
        } = change;
        enc.u8(*kind);
        for key in [addr_a_before, addr_b_before, addr_a_after, addr_b_after] {
            enc.u32(*key);
        }
        enc.i64(*start_before_ns);
        enc.i64(*start_after_ns);
    }
    enc.u8(*len);
    enc.u32(*unlisted);
    let ControlChanges {
        items,
        len,
        unlisted,
    } = control_changes;
    for change in items {
        #[rustfmt::skip]
        let ControlChange {
            id, kind, alert_start_from_ns, alert_start_to_ns,
        } = change;
        enc.u32(*id);
        enc.u8(*kind);
        enc.i64(*alert_start_from_ns);
        enc.i64(*alert_start_to_ns);
    }
    enc.u8(*len);
    enc.u32(*unlisted);
}

fn rename_decode(dec: &mut Dec<'_>) -> Result<KeyRename, CodecError> {
    let [frame_ns, decided_ns, ca_start_ns, msaw_start_ns] = dec.i64s()?;
    let kind = dec.u8()?;
    #[rustfmt::skip]
    let [old, new, ca_alerts, ca_joined, ca_self_pairs, msaw_alerts, msaw_joined, controls,
        controls_removed] = dec.u32s()?;
    let mut alerts = AlertChanges::default();
    for change in &mut alerts.items {
        *change = AlertChange {
            kind: dec.u8()?,
            addr_a_before: dec.u32()?,
            addr_b_before: dec.u32()?,
            addr_a_after: dec.u32()?,
            addr_b_after: dec.u32()?,
            start_before_ns: dec.i64()?,
            start_after_ns: dec.i64()?,
        };
    }
    alerts.len = dec.u8()?;
    alerts.unlisted = dec.u32()?;
    let mut control_changes = ControlChanges::default();
    for change in &mut control_changes.items {
        *change = ControlChange {
            id: dec.u32()?,
            kind: dec.u8()?,
            alert_start_from_ns: dec.i64()?,
            alert_start_to_ns: dec.i64()?,
        };
    }
    control_changes.len = dec.u8()?;
    control_changes.unlisted = dec.u32()?;
    #[rustfmt::skip]
    let rename = KeyRename {
        frame_ns, decided_ns, kind, old, new, ca_alerts, ca_start_ns, ca_joined, ca_self_pairs,
        msaw_alerts, msaw_start_ns, msaw_joined, controls, controls_removed, alerts,
        control_changes,
    };
    Ok(rename)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // REQ: OA-REG-158
    #[test]
    fn a_frame_that_begins_past_the_record_is_refused_by_name() {
        let mut enc = Enc::new();
        enc.usize(0);
        enc.usize(1);
        enc.u64(0);
        let read = KeyRenames::default().state_decode(&mut Dec::new(&enc.bytes));
        assert_eq!(read, Err(CodecError::BadValue("key_renames.frame")));
    }
}
