//! A handoff event of the SFDPS feed as a flight operation and as its text row (OA-FLT-088).

use core::fmt::Write;

use oa_flight::{
    OP_HO_ACCEPT, OP_HO_FAIL, OP_HO_INITIATE, OP_HO_RETRACT, OP_HO_TAKE, OP_HO_UPDATE,
};

use super::{
    ascii_trimmed, split_unit_parts, valid_handoff_unit, valid_padded_code, valid_padded_unit_code,
    AdapterError,
};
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

/// Writes the words of the row after its identity: `HO_FEED <step>` and then the offering unit and
/// the unit of the step, each as its unit code and its sector code, `-` for none.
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
    let word = |code: [u8; 4]| match code {
        [0, 0, 0, 0] => Ok("-".to_owned()),
        code => ascii_trimmed(&code),
    };
    // A code shorter than four letters leaves a zero before the sector, so the two are two words.
    let unit = |bytes: [u8; 8]| {
        let (code, sector) = split_unit_parts(&bytes).ok_or(AdapterError::InvalidField)?;
        Ok::<_, AdapterError>((word(code)?, word(sector)?))
    };
    let ((from_code, from_sector), (to_code, to_sector)) = (unit(from)?, unit(to)?);
    Ok(write!(
        out,
        "\tHO_FEED\t{name}\t{from_code}\t{from_sector}\t{to_code}\t{to_sector}"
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

/// Writes an owner-by-parts row of `name`: the unit code, then the sector code or `-`.
pub(super) fn write_owner_parts(
    out: &mut String,
    name: &str,
    unit_code: [u8; 4],
    sector_code: [u8; 4],
) -> Result<core::fmt::Result, AdapterError> {
    if !valid_padded_unit_code(&unit_code)
        || (sector_code != [0; 4] && !valid_padded_code(&sector_code))
    {
        return Err(AdapterError::InvalidField);
    }
    let sector = if sector_code == [0; 4] {
        "-".to_owned()
    } else {
        ascii_trimmed(&sector_code)?
    };
    Ok(write!(
        out,
        "\t{name}\t{}\t{}",
        ascii_trimmed(&unit_code)?,
        sector
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::{serialize_recorded_events, status::tests::events};
    use crate::input::{parse_event_line, NormalizedEvent};

    fn read(rows: &str) -> Vec<NormalizedEvent> {
        rows.split_terminator('\n')
            .skip(1)
            .map(|row| parse_event_line(row).unwrap())
            .collect()
    }

    // Derivation: a row of one word a unit holds `KZAU` with sector `05` as `KZAU05` and `ZYY` with
    // none as `ZYY`; it reads as the same event as the row of two words a unit.
    // REQ: OA-FLT-088
    #[test]
    fn a_feed_handoff_row_of_one_word_a_unit_is_read_as_before() {
        let made = events(
            "OH",
            r#"<enRoute><boundaryCrossings><handoff event="INITIATION"><receivingUnit unitIdentifier="ZYY"/><transferringUnit unitIdentifier="KZAU" sectorIdentifier="05"/></handoff></boundaryCrossings></enRoute>"#,
        );
        let rows = serialize_recorded_events(&made).unwrap();
        let two = "HO_FEED\tOFFER\tKZAU\t05\tZYY\t-";
        assert!(rows.contains(two), "{rows}");
        let old = rows.replace(two, "HO_FEED\tOFFER\tKZAU05\tZYY");
        assert_eq!(read(&old), made);
    }

    // Derivation: an offer from sector 12 of ZXX to sector 1E of ZYY, centre codes of three
    // letters, is written and read back as the same events.
    // REQ: OA-FLT-088
    #[test]
    fn a_feed_handoff_of_units_with_sectors_is_written_and_read_back() {
        let made = events(
            "OH",
            r#"<enRoute><boundaryCrossings><handoff event="INITIATION"><receivingUnit unitIdentifier="ZYY" sectorIdentifier="1E"/><transferringUnit unitIdentifier="ZXX" sectorIdentifier="12"/></handoff></boundaryCrossings></enRoute>"#,
        );
        let rows = serialize_recorded_events(&made).unwrap();
        assert_eq!(read(&rows), made);
    }
}
