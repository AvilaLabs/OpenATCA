//! The handoff events of the feed (OA-FLT-088): which of the two rules one falls under, the table
//! operation it becomes, and the count of those the entry rules would have refused.

use oa_flight::{
    Alt, Flight, Outcome, HO_ACCEPTED, HO_NONE, OP_HO_ACCEPT, OP_HO_FAIL, OP_HO_FEED,
    OP_HO_INITIATE, OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE, R_COUNT,
};

use super::FlightDriverReport;
use crate::input::{FlightOperation, HandoffOperation};

/// The kinds of feed event that set a handoff where the entry rules would have refused the step.
pub const FEED_HANDOFF_BREAKS: [&str; 7] = [
    "offer over a pending handoff",
    "update after an acceptance",
    "update with nothing offered",
    "acceptance by a unit other than the one it was offered to",
    "acceptance with nothing pending",
    "take control of a handoff another unit accepted",
    "take control with nothing pending",
];

/// While a handoff an entry made is pending, a feed event does what an entry of its step does and
/// no more; a failure names no unit and so ends nothing.
pub(super) fn as_entry(existing: Option<Flight>, operation: FlightOperation) -> FlightOperation {
    match operation {
        FlightOperation::HandoffFromFeed {
            operation: step,
            to,
            ..
        } if existing.is_some_and(|flight| flight.ho_state != HO_NONE && flight.ho_fed == 0) => {
            let unit = match step {
                HandoffOperation::Retract | HandoffOperation::Fail => [0; 8],
                _ => to,
            };
            FlightOperation::Handoff {
                operation: step,
                unit,
            }
        }
        other => other,
    }
}

fn step_kind(step: HandoffOperation) -> u8 {
    match step {
        HandoffOperation::Offer => OP_HO_INITIATE,
        HandoffOperation::Update => OP_HO_UPDATE,
        HandoffOperation::Accept => OP_HO_ACCEPT,
        HandoffOperation::Retract => OP_HO_RETRACT,
        HandoffOperation::Fail => OP_HO_FAIL,
        HandoffOperation::Take => OP_HO_TAKE,
    }
}

/// The parts of the table operation, in the order the driver builds one from.
pub(super) type OpParts = (
    u8,
    u8,
    [u8; 12],
    Option<Alt>,
    [u8; 8],
    [u8; 8],
    Option<u32>,
    Option<([u8; 8], [u8; 12], [u8; 12])>,
);

pub(super) fn parts(step: HandoffOperation, from: [u8; 8], to: [u8; 8]) -> OpParts {
    let step = step_kind(step);
    (OP_HO_FEED, step, [0; 12], None, from, to, None, None)
}

/// Counts an applied feed event by what was pending before it.
pub(super) fn count(
    breaks: &mut [u64; 7],
    existing: Option<Flight>,
    operation: FlightOperation,
    result: Outcome,
) {
    let FlightOperation::HandoffFromFeed {
        operation: step,
        to,
        ..
    } = operation
    else {
        return;
    };
    let Some(flight) = existing.filter(|_| result == Outcome::Applied) else {
        return;
    };
    let pending = flight.ho_state != HO_NONE;
    let accepted = flight.ho_state == HO_ACCEPTED;
    let kind = match step {
        HandoffOperation::Offer if pending => 0,
        HandoffOperation::Update if accepted => 1,
        HandoffOperation::Update if !pending => 2,
        HandoffOperation::Accept if pending && flight.ho_to != to => 3,
        HandoffOperation::Accept if !pending => 4,
        HandoffOperation::Take if accepted && flight.ho_accepted_by != to => 5,
        HandoffOperation::Take if !pending => 6,
        _ => return,
    };
    if let Some(count) = breaks.get_mut(kind) {
        *count = count.saturating_add(1);
    }
}

/// As derived, but the feed's counts and the refusals of its operation are printed only when there
/// are some: the state digest of a frame reads this text, so a log written before the feed had an
/// operation of its own replays to the evidence it gave.
impl std::fmt::Debug for FlightDriverReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            adapter,
            flights,
            operations,
            applied,
            unchanged,
            refused_by_operation_reason,
            refusals_logged,
            refusals_unlisted,
            conflicts_by_kind,
            conflicts_logged,
            conflicts_unlisted,
            retirements_consumed,
            silent_removals,
            feed_handoff_breaks,
        } = self;
        // The feed's operation has the last code, so its refusals are the end of the array.
        let (entries, feed) =
            refused_by_operation_reason.split_at(usize::from(OP_HO_FEED) * R_COUNT);
        let refused = if feed.iter().all(|n| *n == 0) {
            entries
        } else {
            refused_by_operation_reason.as_slice()
        };
        let mut out = f.debug_struct("FlightDriverReport");
        out.field("adapter", adapter)
            .field("flights", flights)
            .field("operations", operations)
            .field("applied", applied)
            .field("unchanged", unchanged)
            .field("refused_by_operation_reason", &refused)
            .field("refusals_logged", refusals_logged)
            .field("refusals_unlisted", refusals_unlisted)
            .field("conflicts_by_kind", conflicts_by_kind)
            .field("conflicts_logged", conflicts_logged)
            .field("conflicts_unlisted", conflicts_unlisted)
            .field("retirements_consumed", retirements_consumed);
        if *silent_removals != 0 {
            out.field("silent_removals", silent_removals);
        }
        if *feed_handoff_breaks != [0; 7] {
            out.field("feed_handoff_breaks", feed_handoff_breaks);
        }
        out.finish()
    }
}
