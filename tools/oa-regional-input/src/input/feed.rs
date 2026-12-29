//! The text forms of what the recorded feed states of a flight: `OWNER_PARTS` and `OWNER_FEED
//! <unit> <sector or ->`, `STATUS_FEED <status> <plan or ->` (OA-FLT-089) and `TRACKED_FEED`
//! (OA-FLT-096); and of `DOUBT <mask>` and `RVSM <0 or 1>`.

use oa_flight::{ST_ACTIVE, ST_CANCELLED, ST_COMPLETED, ST_DROPPED, ST_PROPOSED};

use super::{alphanumeric_field, part, unit_code_field, FlightOperation, InputError};

/// The operation of a line of one of these words.
pub(super) fn parse(parts: &[&str]) -> Result<FlightOperation, InputError> {
    if parts.len() == 10 && part(parts, 9)? == "TRACKED_FEED" {
        return Ok(FlightOperation::TrackedFromFeed);
    }
    if parts.len() == 11 && part(parts, 9)? == "DOUBT" {
        return match part(parts, 10)?.parse::<u8>() {
            Ok(mask) if mask != 0 && mask & !oa_flight::DOUBT_ALL == 0 => {
                Ok(FlightOperation::SetDoubt { mask })
            }
            _ => Err(InputError::InvalidInteger),
        };
    }
    if parts.len() == 11 && part(parts, 9)? == "RVSM" {
        return match part(parts, 10)? {
            "1" => Ok(FlightOperation::SetRvsm(Some(true))),
            "0" => Ok(FlightOperation::SetRvsm(Some(false))),
            "-" => Ok(FlightOperation::SetRvsm(None)),
            _ => Err(InputError::InvalidInteger),
        };
    }
    if parts.len() != 12 {
        return Err(InputError::InvalidOperation);
    }
    let optional = |text| match text {
        "-" => Ok(None),
        text => Ok::<_, InputError>(Some(text)),
    };
    let word = part(parts, 9)?;
    if word != "STATUS_FEED" {
        let unit_code = unit_code_field(part(parts, 10)?)?;
        let sector_code = match optional(part(parts, 11)?)? {
            None => [0; 4],
            Some(text) => alphanumeric_field::<4>(text)?,
        };
        return Ok(if word == "OWNER_PARTS" {
            FlightOperation::SetOwnerParts {
                unit_code,
                sector_code,
            }
        } else {
            FlightOperation::SetOwnerFromFeed {
                unit_code,
                sector_code,
            }
        });
    }
    let status = match part(parts, 10)?.parse() {
        Ok(status @ (ST_PROPOSED | ST_ACTIVE | ST_COMPLETED | ST_CANCELLED | ST_DROPPED)) => status,
        _ => return Err(InputError::InvalidInteger),
    };
    let plan_id = match optional(part(parts, 11)?)? {
        None => [0; 12],
        Some(text) => alphanumeric_field::<12>(text)?,
    };
    Ok(FlightOperation::StatusFromFeed { status, plan_id })
}
