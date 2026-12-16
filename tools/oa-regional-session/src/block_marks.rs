//! The marks of the data blocks: what the display draws from the frame lives in the reference
//! display (`oa_reference_display::block_marks`); the conversion of the conflict alerts of the
//! session's own tables to the grades it takes is here. Class: shell.

use oa_display::core::traffic::{BlockAlertMark, TrafficBlockPolicy};
pub(crate) use oa_reference_display::block_marks::*;

/// [`oa_reference_display::block_marks::scene_marks_from`] from the open conflict alerts of the
/// session's tables: both aircraft of each take its grade.
pub(crate) fn scene_marks_into(
    out: &mut SceneMarks,
    conflicts: &[oa_ca::Alert],
    terrain: impl Iterator<Item = u32>,
    altitude: &[BlockAlertMark],
    policies: &[TrafficBlockPolicy],
    scope_unit: Option<[u8; 8]>,
) {
    scene_marks_from(
        out,
        conflicts.iter().flat_map(|alert| {
            let grade = oa_ca::grade::grade_now(alert).rank();
            [(alert.addr_a, grade), (alert.addr_b, grade)]
        }),
        terrain,
        altitude.iter().copied(),
        policies,
        scope_unit,
    );
}

/// [`scene_marks_into`] into a new set of marks.
#[cfg(test)]
pub(crate) fn scene_marks(
    conflicts: &[oa_ca::Alert],
    terrain: impl Iterator<Item = u32>,
    altitude: &[BlockAlertMark],
    policies: &[TrafficBlockPolicy],
    scope_unit: Option<[u8; 8]>,
) -> SceneMarks {
    let mut out = SceneMarks::default();
    scene_marks_into(&mut out, conflicts, terrain, altitude, policies, scope_unit);
    out
}
