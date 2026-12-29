//! A plan status as a flight operation and as its text row: the step of the entry rules, or the
//! status the SFDPS feed publishes (OA-FLT-089).

use core::fmt::Write;

use oa_flight::{
    OP_CANCEL, OP_COMPLETE, OP_DROP, OP_SET_PLAN, ST_CANCELLED, ST_COMPLETED, ST_DROPPED, ST_NONE,
};

use super::{ascii_trimmed, valid_padded_code, AdapterError};
use crate::input::FlightOperation;

/// The operation of the row's `op` when it is a status the feed publishes.
pub(super) fn published(op: &oa_flight::Op) -> Option<(FlightOperation, u32)> {
    if op.feed && op.kind == OP_SET_PLAN && op.state == ST_NONE {
        return Some((FlightOperation::TrackedFromFeed, 0));
    }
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

/// Writes the words of the row of what the feed states of a plan: `STATUS_FEED <status> <plan or
/// ->`, or `TRACKED_FEED` for no status.
pub(super) fn feed_text(
    out: &mut String,
    operation: FlightOperation,
) -> Result<core::fmt::Result, AdapterError> {
    let FlightOperation::StatusFromFeed { status, plan_id } = operation else {
        return Ok(write!(out, "\tTRACKED_FEED"));
    };
    let plan = if plan_id == [0; 12] {
        "-".to_owned()
    } else {
        ascii_trimmed(&plan_id)?
    };
    Ok(write!(out, "\tSTATUS_FEED\t{status}\t{plan}"))
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::super::*;
    use crate::input::{EventKind, FlightOperation, HandoffOperation, NormalizedEvent};

    /// The events of one message of `source` with the elements `body`.
    pub(in crate::recordings) fn events(source: &str, body: &str) -> Vec<NormalizedEvent> {
        let xml = format!(
            r#"<ns5:MessageCollection xmlns:ns5="http://www.faa.aero/nas/3.0"><message xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="ns5:FlightMessageType"><flight xsi:type="ns5:NasFlightType" centre="ZXX" source="{source}" system="SLC" timestamp="2030-01-02T03:04:06.000Z"><gufi codeSpace="urn:uuid">11111111-2222-3333-4444-555555555555</gufi>{body}</flight></message></ns5:MessageCollection>"#
        );
        let receipt_ms = oa_fixm::parse_iso_ms(b"2030-01-02T03:04:07.250Z").unwrap();
        let frame = RecordedFrame {
            source: RecordingSource::Sfdps,
            stream_index: 0,
            receipt_ns: receipt_ms * 1_000_000,
            sequence: 1,
            jms_timestamp_ms: receipt_ms,
            mono_ns: None,
            oaf_flags: 0,
            byte_offset: 0,
            skipped_before: 0,
            kind: oa_feed::Kind::Message,
            payload: xml.into_bytes(),
        };
        let bytes = u64::try_from(frame.payload.len()).unwrap();
        let counts = RecordingCounts {
            total_frames: 1,
            total_bytes: bytes,
            total_decoded_bytes: bytes,
            ..RecordingCounts::default()
        };
        adapt_recorded_frames(&[frame], counts, 16, *b"ZAU1")
            .unwrap()
            .events
    }

    fn flight_ops(events: &[NormalizedEvent]) -> Vec<FlightOperation> {
        events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::Flight(operation) => Some(operation),
                _ => None,
            })
            .collect()
    }

    // Derivation: a track message (source `TH`) with a controlling unit and no plan status is the
    // start of a flight the record may not hold, before its other operations; a message that states
    // its status is not, nor is one of another source or with no unit.
    // REQ: OA-FLT-096
    #[test]
    fn a_track_message_with_no_plan_status_is_the_tracked_operation_and_its_row() {
        let unit = r#"<controllingUnit unitIdentifier="ZXX" sectorIdentifier="03"/>"#;
        let active = format!(r#"<flightStatus fdpsFlightStatus="ACTIVE"/>{unit}"#);
        let tracked = |source: &str, body: &str| {
            let adapted = events(source, body);
            let rows = serialize_recorded_events(&adapted).unwrap();
            let read: Vec<NormalizedEvent> = rows
                .split_terminator('\n')
                .skip(1)
                .map(|row| crate::input::parse_event_line(row).unwrap())
                .collect();
            assert_eq!(read, adapted);
            flight_ops(&adapted).first() == Some(&FlightOperation::TrackedFromFeed)
        };
        assert!(tracked("TH", unit));
        assert!(!tracked("HZ", unit));
        assert!(!tracked("TH", &active));
        assert!(!tracked(
            "TH",
            r#"<flightIdentification aircraftIdentification="TST1"/>"#
        ));
    }

    // Derivation: an offer to a named unit and an acceptance by one, with no plan status, each put
    // the start before the handoff, whether or not the offer names who offers it. A retraction, an
    // update, a take of control, an unknown unit, a stated status and one that cannot be read
    // start nothing.
    // REQ: OA-FLT-096
    #[test]
    fn a_handoff_offered_or_accepted_with_no_plan_status_starts_the_flight_first() {
        let handoff = |event: &str, units: &[(&str, &str)]| {
            let units: String = units
                .iter()
                .map(|(role, unit)| {
                    format!(r#"<{role} unitIdentifier="{unit}" sectorIdentifier="1E"/>"#)
                })
                .collect();
            format!(
                r#"<enRoute><boundaryCrossings><handoff event="{event}">{units}</handoff></boundaryCrossings></enRoute>"#
            )
        };
        let to = ("receivingUnit", "ZYY");
        let from = ("transferringUnit", "ZXX");
        let by = ("acceptingUnit", "ZYY");
        let offer = handoff("INITIATION", &[to, from]);
        for (body, step) in [
            (offer.clone(), HandoffOperation::Offer),
            (handoff("INITIATION", &[to]), HandoffOperation::Offer),
            (handoff("ACCEPTANCE", &[by]), HandoffOperation::Accept),
        ] {
            let ops = flight_ops(&events("OH", &body));
            assert_eq!(ops.first(), Some(&FlightOperation::TrackedFromFeed));
            assert!(
                matches!(ops.get(1), Some(FlightOperation::HandoffFromFeed { operation, .. }) if *operation == step),
                "{ops:?}"
            );
        }
        let stated = |status| format!(r#"<flightStatus fdpsFlightStatus="{status}"/>{offer}"#);
        for body in [
            handoff("RETRACTION", &[]),
            handoff("UPDATE", &[to]),
            handoff("TAKE_CONTROL", &[by]),
            handoff("INITIATION", &[("receivingUnit", "???"), from]),
            handoff("ACCEPTANCE", &[("acceptingUnit", "???")]),
            stated("ACTIVE"),
            stated("NOT_A_STATUS"),
        ] {
            let ops = flight_ops(&events("OH", &body));
            assert!(!ops.contains(&FlightOperation::TrackedFromFeed), "{body}");
        }
    }
}
