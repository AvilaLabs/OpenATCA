//! The plan operations as table operations: those of the entry rules (OA-FLT-007), and a status
//! of the feed (OA-FLT-089), which the table sets.

use oa_flight::{
    OP_CANCEL, OP_COMPLETE, OP_DEPART, OP_DROP, OP_SET_PLAN, ST_ACTIVE, ST_CANCELLED, ST_COMPLETED,
    ST_DROPPED, ST_PROPOSED,
};

use super::feed_handoff::OpParts;
use crate::input::FlightOperation;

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
