//! The plan operations as table operations: those of the entry rules (OA-FLT-007), and a status
//! of the feed (OA-FLT-089), which the table sets.

use oa_flight::{
    OP_CANCEL, OP_COMPLETE, OP_DEPART, OP_DROP, OP_SET_PLAN, ST_ACTIVE, ST_CANCELLED, ST_COMPLETED,
    ST_DROPPED, ST_PROPOSED,
};

use oa_flight::{flight_get, flights_len, key_gufi, FlightKey};

use super::feed_handoff::OpParts;
use super::FlightDriver;
use crate::input::{EventKind, FlightOperation, NormalizedEvent};

/// The key of the flight a plan of the event would add to the table, and whether the plan is live;
/// `None` for any other event and for a flight already held.
fn new_flight(driver: &FlightDriver, event: &NormalizedEvent) -> Option<(FlightKey, bool)> {
    let EventKind::Flight(operation) = event.kind else {
        return None;
    };
    let (key, live) = match operation {
        FlightOperation::SetPlan { .. }
        | FlightOperation::StatusFromFeed {
            status: ST_PROPOSED | ST_ACTIVE,
            ..
        } => (key_gufi(event.identity.flight_gufi), true),
        FlightOperation::TrackedFromFeed if driver.memory.may_start(event.identity.flight_gufi) => {
            (key_gufi(event.identity.flight_gufi), true)
        }
        FlightOperation::SetPlanByKey { key, .. } => (key, true),
        FlightOperation::StatusFromFeed {
            status: ST_DROPPED, ..
        } => (key_gufi(event.identity.flight_gufi), false),
        _ => return None,
    };
    flight_get(&driver.table, &key)
        .is_none()
        .then_some((key, live))
}

/// Detect the known core table-capacity refusal before the event can advance accepted timestamps.
pub fn flight_table_capacity_refusal(driver: &FlightDriver, event: &NormalizedEvent) -> bool {
    new_flight(driver, event).is_some() && flights_len(&driver.table) >= driver.capacity
}

/// Whether the event is a live plan of a flight not held, which a dropped plan makes way for.
pub(crate) fn flight_new_live_plan(driver: &FlightDriver, event: &NormalizedEvent) -> bool {
    new_flight(driver, event).is_some_and(|(_, live)| live)
}

/// The parts of a plan operation; `operation` is one.
pub(super) fn parts(operation: FlightOperation) -> OpParts {
    let (kind, state, plan_id) = match operation {
        FlightOperation::SetPlan { plan_id, status }
        | FlightOperation::SetPlanByKey {
            plan_id, status, ..
        } => {
            let state = match status {
                1 => ST_PROPOSED,
                2 => ST_ACTIVE,
                other => other,
            };
            (OP_SET_PLAN, state, plan_id)
        }
        FlightOperation::StatusFromFeed { status, plan_id } => {
            let kind = match status {
                ST_COMPLETED => OP_COMPLETE,
                ST_CANCELLED => OP_CANCEL,
                ST_DROPPED => OP_DROP,
                _ => OP_SET_PLAN,
            };
            (kind, status, plan_id)
        }
        FlightOperation::CancelPlanByKey { plan_id, .. } => (OP_CANCEL, 0, plan_id),
        FlightOperation::Depart => (OP_DEPART, 0, [0; 12]),
        FlightOperation::Complete => (OP_COMPLETE, 0, [0; 12]),
        FlightOperation::Drop => (OP_DROP, 0, [0; 12]),
        _ => (OP_CANCEL, 0, [0; 12]),
    };
    (kind, state, plan_id, None, [0; 8], [0; 8], None, None)
}
