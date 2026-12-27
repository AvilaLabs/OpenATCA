//! The level bust memory as bytes (OA-REG-153): each track's altitude conformance, the frame each
//! raised alert was first raised on, and the ground rule's counts.

use super::*;
use oa_field_codec::CodecError;
use oa_track_core::alt_conform::{alt_conform_mem_decode, alt_conform_mem_encode};

/// Appends the level bust memory.
pub(in crate::surveillance) fn level_bust_encode(
    conform: &BTreeMap<u32, AltConformSlot>,
    raised: &BTreeMap<u32, u64>,
    ground: &GroundRule,
    enc: &mut Enc,
) {
    enc.usize(conform.len());
    for (address, slot) in conform {
        let AltConformSlot {
            source_ns,
            mem,
            reference_ft,
            left_ns,
            deviates,
            alert,
            until_ns,
        } = slot;
        enc.u32(*address);
        enc.i64(*source_ns);
        alt_conform_mem_encode(mem, enc);
        enc.bool(reference_ft.is_some());
        enc.i32(reference_ft.unwrap_or(0));
        enc.bool(left_ns.is_some());
        enc.i64(left_ns.unwrap_or(0));
        enc.bool(*deviates);
        enc.bool(*alert);
        enc.bool(until_ns.is_some());
        enc.i64(until_ns.unwrap_or(0));
    }
    enc.usize(raised.len());
    for (address, frame) in raised {
        enc.u32(*address);
        enc.u64(*frame);
    }
    let GroundRule {
        // Rewritten by each frame before anything reads it.
        col: _,
        alt_on_ground,
        alt_alerts_raised,
    } = ground;
    enc.u32(*alt_on_ground);
    enc.u64(*alt_alerts_raised);
}

/// The value of a flag and its field; a false flag writes a zero.
fn held<T: Default + PartialEq>(flag: bool, value: T) -> Result<Option<T>, CodecError> {
    refuse_unless(flag || value == T::default(), "level_bust.conform")?;
    Ok(flag.then_some(value))
}

/// Reads what [`level_bust_encode`] wrote into empty tables; each holds at most `max` tracks.
pub(in crate::surveillance) fn level_bust_decode(
    max: usize,
    conform: &mut BTreeMap<u32, AltConformSlot>,
    raised: &mut BTreeMap<u32, u64>,
    ground: &mut GroundRule,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    for _ in 0..dec.len(max, "level_bust.conform")? {
        let address = dec.u32()?;
        let slot = AltConformSlot {
            source_ns: dec.i64()?,
            mem: alt_conform_mem_decode(dec)?,
            reference_ft: held(dec.bool()?, dec.i32()?)?,
            left_ns: held(dec.bool()?, dec.i64()?)?,
            deviates: dec.bool()?,
            alert: dec.bool()?,
            until_ns: held(dec.bool()?, dec.i64()?)?,
        };
        let told_right = !slot.alert || slot.deviates;
        let left_right = !slot.deviates || slot.left_ns.is_some();
        let until_right = slot.until_ns.is_none() || slot.alert;
        refuse_unless(
            told_right && left_right && until_right,
            "level_bust.conform",
        )?;
        let new = conform.insert(address, slot).is_none();
        refuse_unless(new, "level_bust.conform")?;
    }
    for _ in 0..dec.len(max, "level_bust.raised")? {
        let new = raised.insert(dec.u32()?, dec.u64()?).is_none();
        refuse_unless(new, "level_bust.raised")?;
    }
    ground.alt_on_ground = dec.u32()?;
    ground.alt_alerts_raised = dec.u64()?;
    Ok(())
}
