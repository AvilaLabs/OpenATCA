//! What a probe cycle reads of the one before, as bytes (OA-REG-152): the leg each flight was
//! given, by its address. The tables are filled again by every cycle; the list of special use
//! volumes is the next cycle's to make; the tally is a measurement's and no cycle reads it.

use std::collections::BTreeMap;

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::ProbeWorkspace;

/// Appends the legs held.
pub(crate) fn probe_legs_encode(workspace: &ProbeWorkspace, enc: &mut Enc) {
    enc.usize(workspace.leg_hold.len());
    for (address, (route, next)) in &workspace.leg_hold {
        enc.u32(*address);
        enc.raw(route);
        enc.usize(*next);
    }
}

/// Reads into `workspace` what [`probe_legs_encode`] wrote.
pub(crate) fn probe_legs_decode(
    workspace: &mut ProbeWorkspace,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let len = dec.usize()?;
    refuse_unless(len <= workspace.capacity, "probe_legs")?;
    let mut legs = BTreeMap::new();
    let mut last = None;
    for _ in 0..len {
        let address = dec.u32()?;
        refuse_unless(last < Some(address), "probe_legs")?;
        last = Some(address);
        legs.insert(address, (dec.arr()?, dec.usize()?));
    }
    workspace.leg_hold = legs;
    Ok(())
}
