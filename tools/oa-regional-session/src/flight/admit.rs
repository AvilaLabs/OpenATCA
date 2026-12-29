//! What a normalized event must be for the flight adapter to take it. Core.

use super::*;

pub(super) fn validate_flight_event(
    event: &NormalizedEvent,
    prior_receipt_ns: Option<i64>,
) -> Result<(), FlightDriverError> {
    if event
        .source_message_id
        .is_some_and(|message_id| event.source != SourceKind::Flight || message_id > event.sequence)
    {
        return Err(FlightDriverError::InvalidBatchOrder);
    }
    if event.source_ns < 0 || event.receipt_ns < 0 || event.source_ns > event.receipt_ns {
        return Err(FlightDriverError::InvalidTimestamp);
    }
    if oa_sealed::in_sealed_window(event.source_ns) || oa_sealed::in_sealed_window(event.receipt_ns)
    {
        return Err(FlightDriverError::SealedTimestamp);
    }
    if prior_receipt_ns.is_some_and(|prior| event.receipt_ns < prior) {
        return Err(FlightDriverError::InvalidTimestamp);
    }
    let expected_source = match event.kind {
        EventKind::Position { .. }
        | EventKind::Ground
        | EventKind::GroundUnknown
        | EventKind::EmergencyStatus { .. } => Some(SourceKind::Surveillance),
        EventKind::Flight(_) | EventKind::Operator(_) | EventKind::Meter(_) => {
            Some(SourceKind::Flight)
        }
        EventKind::Route { .. } | EventKind::FiledRoute { .. } | EventKind::ActiveCursor { .. } => {
            Some(SourceKind::Route)
        }
        EventKind::FeedState { .. } => None,
    };
    if expected_source.is_some_and(|expected| event.source != expected) {
        return Err(FlightDriverError::WrongSourceKind);
    }
    let stamped_event = matches!(
        event.kind,
        EventKind::Flight(_)
            | EventKind::Operator(_)
            | EventKind::Route { .. }
            | EventKind::FiledRoute { .. }
            | EventKind::ActiveCursor { .. }
    );
    if stamped_event && (event.source_ns % 1_000_000 != 0 || event.receipt_ns % 1_000_000 != 0) {
        return Err(FlightDriverError::NonMillisecondAdapterTimestamp);
    }
    Ok(())
}
