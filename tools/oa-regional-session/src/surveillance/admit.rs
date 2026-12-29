//! What a normalized event must be for the surveillance stage to take it. Core.

use super::*;

pub(super) fn surveillance_stage_event_at_cutoff(
    s: &Surveillance,
    event: &NormalizedEvent,
    require_active_frame: bool,
) -> Result<(), SurveillanceStageError> {
    if s.failed {
        return Err(SurveillanceStageError::FailedSession);
    }
    if oa_sealed::in_sealed_window(event.source_ns)
        || oa_sealed::in_sealed_window(event.receipt_ns)
        || oa_sealed::in_sealed_window(event.input_receipt_ns)
    {
        return Err(SurveillanceStageError::SealedTimestamp);
    }
    let receipt_state_invalid = if require_active_frame {
        s.completed || Some(event.receipt_ns) != s.previous_ns
    } else if s.completed {
        s.previous_ns
            .is_some_and(|previous| event.receipt_ns <= previous)
    } else {
        Some(event.receipt_ns) != s.previous_ns
    };
    if receipt_state_invalid
        || event.receipt_ns < 0
        || event.input_receipt_ns < 0
        || event.input_receipt_ns > event.receipt_ns
        || event.source_ns < 0
        || event.source_ns > event.input_receipt_ns
    {
        return Err(SurveillanceStageError::WrongReceiptOrTimestamp);
    }
    let source_matches = match event.kind {
        EventKind::Position { .. }
        | EventKind::Ground
        | EventKind::GroundUnknown
        | EventKind::EmergencyStatus { .. } => event.source == SourceKind::Surveillance,
        EventKind::Flight(_) | EventKind::Operator(_) | EventKind::Meter(_) => {
            event.source == SourceKind::Flight
        }
        EventKind::Route { .. } | EventKind::FiledRoute { .. } | EventKind::ActiveCursor { .. } => {
            event.source == SourceKind::Route
        }
        EventKind::FeedState { .. } => true,
    };
    if !source_matches {
        return Err(SurveillanceStageError::WrongSourceKind);
    }
    if matches!(
        event.kind,
        EventKind::Ground | EventKind::GroundUnknown | EventKind::EmergencyStatus { .. }
    ) {
        let address = event.identity.aircraft_address;
        if event.identity.flight_gufi != 0 || address == 0 || address > MAX_AIRCRAFT_ADDRESS {
            return Err(SurveillanceStageError::InvalidPosition);
        }
    }
    if matches!(
        event.kind,
        EventKind::EmergencyStatus { status } if status > crate::input::MAX_EMERGENCY_STATUS
    ) {
        return Err(SurveillanceStageError::InvalidPosition);
    }
    if is_phase_candidate(event) && ground_records_full(s, event.identity.aircraft_address) {
        return Err(SurveillanceStageError::GroundEvidenceCapacity);
    }
    if let EventKind::Position {
        latitude_e7,
        longitude_e7,
        track_callsign,
        accuracy,
        squawk,
        ..
    } = event.kind
    {
        if event.identity.aircraft_address == 0
            || squawk.is_some_and(|code| code > crate::input::MAX_SQUAWK)
            || event.identity.aircraft_address > MAX_AIRCRAFT_ADDRESS
            || !accuracy.is_valid()
            || !(-900_000_000..=900_000_000).contains(&latitude_e7)
            || !(-1_800_000_000..=1_800_000_000).contains(&longitude_e7)
        {
            return Err(SurveillanceStageError::InvalidPosition);
        }
        if track_callsign.is_some_and(|callsign| !valid_track_callsign(callsign)) {
            return Err(SurveillanceStageError::InvalidPosition);
        }
    }
    Ok(())
}
