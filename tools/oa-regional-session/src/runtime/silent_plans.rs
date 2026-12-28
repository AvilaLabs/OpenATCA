//! What a frame does to plans by its join: a join over a manual tag is refused. And what keeps a
//! quiet plan in a full table.

use super::RegionalRuntime;
use crate::{flight, surveillance};

/// Counts, for each manually tagged target, the frame in which an automatic join names another
/// flight than the controller's: the tag stands (OA-TRK-455).
pub(super) fn refuse_joins_over_tags(
    runtime: &mut RegionalRuntime,
    join: &crate::plan_join::PlanJoin,
) {
    let control = surveillance::surveillance_control(&runtime.surveillance);
    if control.idle() {
        return;
    }
    let mut refused = 0u32;
    for (key, gufi) in control.tags() {
        let Some(row) = join.row(key) else { continue };
        let names_other = [row.by_address, row.by_code]
            .into_iter()
            .filter(|slot| *slot != crate::plan_join::NO_SLOT)
            .any(|slot| flight::plan_gufi(&runtime.flights, slot).is_some_and(|g| g != gufi));
        refused += u32::from(names_other || row.open());
    }
    for _ in 0..refused {
        surveillance::surveillance_control_mut(&mut runtime.surveillance).note_join_refused();
    }
}

/// Removes the plan quiet the longest to give a new one its place (OA-FLT-092), passing over those
/// a track is joined to, tagged or coasting with, that wait for a target to be tagged, are on hold
/// or are in an open point-out. Its key.
pub(super) fn drop_quiet_plan(
    runtime: &mut RegionalRuntime,
    now_ms: i64,
) -> Result<Option<oa_flight::FlightKey>, String> {
    let joined: Vec<u32> = (runtime.frame_buffers.iter())
        .flat_map(|buffers| buffers.join.rows())
        .flat_map(|row| [row.by_address, row.by_code])
        .collect();
    let control = surveillance::surveillance_control(&runtime.surveillance);
    let mut held: Vec<u128> = control.tags().map(|(_, gufi)| gufi).collect();
    held.extend(control.tags_waiting());
    held.extend(control.coasts().iter().map(|coast| coast.gufi));
    held.extend(
        oa_flight::po_open(flight::flight_pointouts(&runtime.flights)).map(|po| po.subject.gufi),
    );
    if let Some(holds) = &runtime.holds {
        held.extend(holds.flights().into_iter().map(|(gufi, ..)| gufi));
    }
    flight::flight_driver_drop_quiet(
        &mut runtime.flights,
        now_ms,
        runtime.centre,
        &|slot, gufi| joined.contains(&slot) || held.contains(&gufi),
    )
    .map_err(|error| format!("quiet plan removal receipt: {error}"))
}

#[cfg(test)]
#[path = "silent_plans_tests.rs"]
mod tests;
