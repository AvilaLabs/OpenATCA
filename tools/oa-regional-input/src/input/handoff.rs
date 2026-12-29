//! The handoff operations of the normalized input and their text forms: `HO_OFFER`, `HO_UPDATE`,
//! `HO_ACCEPT`, `HO_TAKE`, `HO_RETRACT` and `HO_FAIL` from a controller's side, and
//! `HO_FEED <step> <unit> <sector> <unit> <sector>` for a handoff event of the recorded feed: the
//! offering unit and the unit of the step, `-` for none. A row of one word a unit is read too.

use super::{field, optional_field, part, FlightOperation, InputError};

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
    if word == "HO_FEED" && matches!(parts.len(), 13 | 15) {
        let (from, to) = if parts.len() == 13 {
            (
                optional_field::<8>(part(parts, 11)?)?,
                optional_field::<8>(part(parts, 12)?)?,
            )
        } else {
            (
                unit_of_words(part(parts, 11)?, part(parts, 12)?)?,
                unit_of_words(part(parts, 13)?, part(parts, 14)?)?,
            )
        };
        return Ok(FlightOperation::HandoffFromFeed {
            operation: step(part(parts, 10)?)?,
            from,
            to,
        });
    }
    let operation = step(word.strip_prefix("HO_").unwrap_or_default())?;
    if parts.len() != 11 {
        return Err(InputError::InvalidOperation);
    }
    let unit = match operation {
        // A retraction may name no unit.
        HandoffOperation::Retract => optional_field::<8>(part(parts, 10)?)?,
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

/// The unit of its two words, the unit code and the sector code, `-` for none.
fn unit_of_words(code: &str, sector: &str) -> Result<[u8; 8], InputError> {
    let [a, b, c, d] = optional_field::<4>(code)?;
    let [e, f, g, h] = optional_field::<4>(sector)?;
    Ok([a, b, c, d, e, f, g, h])
}
