//! The refusals the driver itself makes, each counted by its reason.

use super::{AdapterRefusal, FlightApplyOutcome, FlightDriver};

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
