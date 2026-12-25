//! The sector plan as bytes (OA-REG-152). The reader is given the plan the run's configuration
//! made and refuses one with other sectors or positions. Every type is taken apart with no `..`.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::SectorPlan;
use crate::Counts;

/// Appends the tables, the assignments and the one before, the version and the counts.
pub fn sector_plan_encode(plan: &SectorPlan, enc: &mut Enc) {
    let SectorPlan {
        sectors,
        n_sectors,
        positions,
        n_positions,
        holder,
        previous,
        has_previous,
        configured,
        version,
        counts,
    } = plan;
    enc.usize(*n_sectors);
    for id in sectors.iter().take(*n_sectors) {
        enc.raw(id);
    }
    enc.usize(*n_positions);
    for id in positions.iter().take(*n_positions) {
        enc.raw(id);
    }
    enc.raw(holder);
    enc.raw(previous);
    enc.bool(*has_previous);
    enc.bool(*configured);
    enc.u64(*version);
    let Counts { accepted, refused } = counts;
    enc.u64(*accepted);
    for count in refused {
        enc.u64(*count);
    }
}

/// Reads into `plan` what [`sector_plan_encode`] wrote. After a refusal the plan is not to be
/// used.
pub fn sector_plan_decode(plan: &mut SectorPlan, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    refuse_unless(dec.usize()? == plan.n_sectors, "sector_plan.sectors")?;
    for id in plan.sectors.iter().take(plan.n_sectors) {
        refuse_unless(dec.arr::<8>()? == *id, "sector_plan.sectors")?;
    }
    refuse_unless(dec.usize()? == plan.n_positions, "sector_plan.positions")?;
    for id in plan.positions.iter().take(plan.n_positions) {
        refuse_unless(dec.arr::<8>()? == *id, "sector_plan.positions")?;
    }
    let holder = dec.arr()?;
    let previous = dec.arr()?;
    let has_previous = dec.bool()?;
    refuse_unless(dec.bool()? == plan.configured, "sector_plan.configured")?;
    let known = |held: &[u8]| {
        held.iter()
            .take(plan.n_sectors)
            .all(|at| usize::from(*at) < plan.n_positions)
    };
    refuse_unless(known(&holder) && known(&previous), "sector_plan.holder")?;
    plan.holder = holder;
    plan.previous = previous;
    plan.has_previous = has_previous;
    plan.version = dec.u64()?;
    plan.counts.accepted = dec.u64()?;
    for count in &mut plan.counts.refused {
        *count = dec.u64()?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
