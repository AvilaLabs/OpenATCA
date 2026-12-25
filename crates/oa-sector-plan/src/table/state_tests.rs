//! The sector plan as bytes (OA-REG-152).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::Assignment;

fn configured() -> SectorPlan {
    let mut plan = SectorPlan::new(1);
    plan.add_sector(*b"SECTOR1\0").unwrap();
    plan.add_position(*b"POSA\0\0\0\0").unwrap();
    plan.add_position(*b"POSB\0\0\0\0").unwrap();
    plan.configure(&[Assignment {
        sector: *b"SECTOR1\0",
        position: *b"POSA\0\0\0\0",
    }])
    .unwrap();
    plan
}

/// The sector moved to the second position, so the one before and the version differ.
fn original() -> SectorPlan {
    let mut plan = configured();
    plan.holder[0] = 1;
    plan.has_previous = true;
    plan.version = 2;
    plan.counts.accepted = 1;
    plan
}

fn written(plan: &SectorPlan) -> Vec<u8> {
    let mut enc = Enc::new();
    sector_plan_encode(plan, &mut enc);
    enc.bytes
}

fn read(into: &mut SectorPlan, bytes: &[u8]) -> Result<(), CodecError> {
    let mut dec = Dec::new(bytes);
    sector_plan_decode(into, &mut dec)?;
    dec.finish()
}

// REQ: OA-REG-152
#[test]
fn the_plan_read_back_is_the_one_written() {
    let plan = original();
    let mut back = configured();
    read(&mut back, &written(&plan)).unwrap();
    assert!(back.same_state(&plan));
    assert_eq!(written(&back), written(&plan));
}

// REQ: OA-REG-152
#[test]
fn a_plan_that_does_not_fit_is_refused_by_field() {
    let refused = |change: fn(&mut SectorPlan)| {
        let mut plan = original();
        change(&mut plan);
        read(&mut configured(), &written(&plan)).unwrap_err()
    };
    let field = CodecError::BadValue;
    assert_eq!(refused(|p| p.n_sectors = 0), field("sector_plan.sectors"));
    assert_eq!(
        refused(|p| p.positions.swap(0, 1)),
        field("sector_plan.positions")
    );
    assert_eq!(
        refused(|p| p.configured = false),
        field("sector_plan.configured")
    );
    assert_eq!(refused(|p| p.holder[0] = 2), field("sector_plan.holder"));
}
