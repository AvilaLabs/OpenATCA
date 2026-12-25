//! The handoff operations of the normalized input and their text forms: `HO_OFFER`, `HO_UPDATE`,
//! `HO_ACCEPT`, `HO_TAKE`, `HO_RETRACT` and `HO_FAIL` from a controller's side, and
//! `HO_FEED <step> <from or -> <to or ->` for a handoff event of the recorded feed.

use super::{field, part, FlightOperation, InputError};

/// Handoff state operation. Only `Take` transfers flight ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffOperation {
    /// A NAM RLA acknowledges/routs an offer; it does not mean controller acceptance.
    Update,
    Offer,
    Accept,
    Take,
    /// An initiating-center RTA retracts an offer. It differs from LRM failure.
    Retract,
    Fail,
}
// A7.2: cold enum, size guard waived; one normalized handoff operation.

/// The flight operation of the line whose word `word` begins with `HO_`.
pub(super) fn parse(word: &str, parts: &[&str]) -> Result<FlightOperation, InputError> {
    if word == "HO_FEED" && parts.len() == 13 {
        return Ok(FlightOperation::HandoffFromFeed {
            operation: step(part(parts, 10)?)?,
            from: unit_or_none(part(parts, 11)?)?,
            to: unit_or_none(part(parts, 12)?)?,
        });
    }
    let operation = step(word.strip_prefix("HO_").unwrap_or_default())?;
    if parts.len() != 11 {
        return Err(InputError::InvalidOperation);
    }
    let unit = match operation {
        // A retraction may name no unit.
        HandoffOperation::Retract => unit_or_none(part(parts, 10)?)?,
        _ => field::<8>(part(parts, 10)?)?,
    };
    Ok(FlightOperation::Handoff { operation, unit })
}

fn step(word: &str) -> Result<HandoffOperation, InputError> {
    Ok(match word {
        "OFFER" => HandoffOperation::Offer,
        "UPDATE" => HandoffOperation::Update,
        "ACCEPT" => HandoffOperation::Accept,
        "TAKE" => HandoffOperation::Take,
        "RETRACT" => HandoffOperation::Retract,
        "FAIL" => HandoffOperation::Fail,
        _ => return Err(InputError::InvalidOperation),
    })
}

fn unit_or_none(text: &str) -> Result<[u8; 8], InputError> {
    match text {
        "-" => Ok([0; 8]),
        text => field::<8>(text),
    }
}
