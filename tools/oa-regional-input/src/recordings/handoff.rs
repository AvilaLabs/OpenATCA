//! A handoff event of the SFDPS feed as a flight operation and as its text row (OA-FLT-088).

use core::fmt::Write;

use oa_flight::{
    OP_HO_ACCEPT, OP_HO_FAIL, OP_HO_INITIATE, OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE,
};

use super::{ascii_trimmed, valid_handoff_unit, AdapterError};
use crate::input::{FlightOperation, HandoffOperation};

/// The operation of an `OP_HO_FEED` of the step `step`; `None` when the unit the step needs is not
/// usable. A unit is as the controlling unit is, a unit code and a sector code in eight bytes
/// (OA-FLT-018), and one not named is zero. A retraction and a failure name no unit of their own.
pub(super) fn feed_operation(
    step: u8,
    unit_a: [u8; 8],
    unit_b: [u8; 8],
) -> Option<FlightOperation> {
    let operation = match step {
        OP_HO_INITIATE => HandoffOperation::Offer,
        OP_HO_UPDATE => HandoffOperation::Update,
        OP_HO_ACCEPT => HandoffOperation::Accept,
        OP_HO_TAKE => HandoffOperation::Take,
        OP_HO_RETRACT => HandoffOperation::Retract,
        OP_HO_FAIL => HandoffOperation::Fail,
        _ => return None,
    };
    let ends = matches!(
        operation,
        HandoffOperation::Retract | HandoffOperation::Fail
    );
    if !ends && !valid_handoff_unit(&unit_b) {
        return None;
    }
    let from = if valid_handoff_unit(&unit_a) {
        unit_a
    } else {
        [0; 8]
    };
    Some(FlightOperation::HandoffFromFeed {
        operation,
        from,
        to: if ends { [0; 8] } else { unit_b },
    })
}

/// Writes the words of the row after its identity: `HO_FEED <step> <from or -> <to or ->`.
pub(super) fn feed_text(
    out: &mut String,
    operation: HandoffOperation,
    from: [u8; 8],
    to: [u8; 8],
) -> Result<core::fmt::Result, AdapterError> {
    let name = match operation {
        HandoffOperation::Update => "UPDATE",
        HandoffOperation::Offer => "OFFER",
        HandoffOperation::Accept => "ACCEPT",
        HandoffOperation::Take => "TAKE",
        HandoffOperation::Retract => "RETRACT",
        HandoffOperation::Fail => "FAIL",
    };
    let unit = |bytes: [u8; 8]| match bytes {
        [0, 0, 0, 0, 0, 0, 0, 0] => Ok("-".to_owned()),
        bytes => ascii_trimmed(&bytes),
    };
    Ok(write!(
        out,
        "\tHO_FEED\t{name}\t{}\t{}",
        unit(from)?,
        unit(to)?
    ))
}

/// Writes the words of the row of a handoff entered as steps. A retraction may name no unit.
pub(super) fn entry_text(
    out: &mut String,
    operation: HandoffOperation,
    unit: [u8; 8],
) -> Result<core::fmt::Result, AdapterError> {
    let name = match operation {
        HandoffOperation::Update => "HO_UPDATE",
        HandoffOperation::Offer => "HO_OFFER",
        HandoffOperation::Accept => "HO_ACCEPT",
        HandoffOperation::Take => "HO_TAKE",
        HandoffOperation::Retract => "HO_RETRACT",
        HandoffOperation::Fail => "HO_FAIL",
    };
    Ok(
        if operation == HandoffOperation::Retract && unit == [0; 8] {
            write!(out, "\t{name}\t-")
        } else {
            write!(out, "\t{name}\t{}", ascii_trimmed(&unit)?)
        },
    )
}
