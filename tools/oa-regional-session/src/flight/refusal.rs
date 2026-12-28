//! The refusals the driver itself makes, each counted by its reason.

use super::{
    AdapterRefusal, FlightApplyOutcome, FlightDriver, FlightDriverError, FlightDriverStats,
};

pub(super) fn record_adapter_refusal(
    driver: &mut FlightDriver,
    reason: AdapterRefusal,
) -> FlightApplyOutcome {
    driver.stats.adapter_refusals = driver.stats.adapter_refusals.saturating_add(1);
    match reason {
        AdapterRefusal::OwnerChangeRequiresTake => {
            driver.stats.owner_change_requires_take =
                driver.stats.owner_change_requires_take.saturating_add(1);
        }
        AdapterRefusal::AcceptingUnitIsNotOfferedTarget => {
            driver.stats.accepting_unit_mismatches =
                driver.stats.accepting_unit_mismatches.saturating_add(1);
        }
        AdapterRefusal::TakingUnitIsNotOfferedTarget => {
            driver.stats.taking_unit_mismatches =
                driver.stats.taking_unit_mismatches.saturating_add(1);
        }
        AdapterRefusal::OfferRequiresCurrentOwner => {
            driver.stats.offers_without_owner = driver.stats.offers_without_owner.saturating_add(1);
        }
        AdapterRefusal::FailingUnitIsNotOfferingOwner => {
            driver.stats.failing_unit_mismatches =
                driver.stats.failing_unit_mismatches.saturating_add(1);
        }
    }
    FlightApplyOutcome {
        operation: None,
        adapter_refusal: Some(reason),
        ignored_non_flight_event: false,
    }
}

/// Counts an event refused before it reached the table.
pub(super) fn record_input_refusal(stats: &mut FlightDriverStats, error: FlightDriverError) {
    match error {
        FlightDriverError::InvalidTimestamp | FlightDriverError::SealedTimestamp => {
            stats.invalid_timestamps = stats.invalid_timestamps.saturating_add(1);
        }
        FlightDriverError::WrongSourceKind => {
            stats.source_mismatch_refusals = stats.source_mismatch_refusals.saturating_add(1);
        }
        FlightDriverError::NonMillisecondAdapterTimestamp => {
            stats.timestamp_precision_refusals =
                stats.timestamp_precision_refusals.saturating_add(1);
        }
        FlightDriverError::InvalidBatchOrder => {
            stats.event_order_refusals = stats.event_order_refusals.saturating_add(1);
        }
        FlightDriverError::InvalidConfig | FlightDriverError::ReceiptBatchTooLarge => {}
    }
}
