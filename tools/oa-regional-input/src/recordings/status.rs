//! A plan status as a flight operation and as its text row: the step of the entry rules, or the
//! status the SFDPS feed publishes (OA-FLT-089).

use core::fmt::Write;

use oa_flight::{
    OP_CANCEL, OP_COMPLETE, OP_DROP, OP_SET_PLAN, ST_CANCELLED, ST_COMPLETED, ST_DROPPED,
};

use super::{ascii_trimmed, valid_padded_code, AdapterError};
use crate::input::FlightOperation;

/// The operation of the row's `op` when it is a status the feed publishes.
pub(super) fn published(op: &oa_flight::Op) -> Option<(FlightOperation, u32)> {
    op.feed
        .then(|| operation(op.kind, op.state, op.plan_id, true))
        .flatten()
        .map(|operation| (operation, 0))
}

/// The operation of a plan status operation of the table, `feed` when it is the feed's; `None`
/// when a live plan states no usable plan identifier.
pub(super) fn operation(
    kind: u8,
    state: u8,
    plan_id: [u8; 12],
    feed: bool,
) -> Option<FlightOperation> {
    let live = kind == OP_SET_PLAN;
    if live && !valid_padded_code(&plan_id) {
        return None;
    }
    let (status, entry) = match kind {
        OP_COMPLETE => (ST_COMPLETED, FlightOperation::Complete),
        OP_CANCEL => (ST_CANCELLED, FlightOperation::Cancel),
        OP_DROP => (ST_DROPPED, FlightOperation::Drop),
        _ => (
            state,
            FlightOperation::SetPlan {
                plan_id,
                status: state,
            },
        ),
    };
    Some(if feed {
        FlightOperation::StatusFromFeed {
            status,
            plan_id: if live { plan_id } else { [0; 12] },
        }
    } else {
        entry
    })
}

/// Writes the words of the row of a plan of the entry rules: `PLAN <plan> <status>`.
pub(super) fn plan_text(
    out: &mut String,
    plan_id: [u8; 12],
    status: u8,
) -> Result<core::fmt::Result, AdapterError> {
    if !valid_padded_code(&plan_id) {
        return Err(AdapterError::InvalidField);
    }
    Ok(write!(
        out,
        "\tPLAN\t{}\t{status}",
        ascii_trimmed(&plan_id)?
    ))
}

/// Writes the words of the row of a status of the feed: `STATUS_FEED <status> <plan or ->`.
pub(super) fn feed_text(
    out: &mut String,
    status: u8,
    plan_id: [u8; 12],
) -> Result<core::fmt::Result, AdapterError> {
    let plan = if plan_id == [0; 12] {
        "-".to_owned()
    } else {
        ascii_trimmed(&plan_id)?
    };
    Ok(write!(out, "\tSTATUS_FEED\t{status}\t{plan}"))
}
