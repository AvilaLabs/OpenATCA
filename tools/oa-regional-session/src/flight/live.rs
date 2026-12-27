//! The facility's live plans as the join reads them. Core: no allocation past the reserved room.

use super::{plan_view_live, FlightDriver, ICAO_ADDRESS_MAX};
use crate::plan_join::{underway, LivePlan};

/// Fills `out`, emptied first, with the plans the facility (the plan views of `centre`) holds live,
/// in table order: each one's place, its ICAO address (0 when none or anonymous) and its assigned
/// beacon code (0 when none). One walk of the table; nothing is counted. `out` is the caller's
/// reserved buffer (OA-FLT-083).
pub(crate) fn live_plans_into(driver: &FlightDriver, centre: [u8; 4], out: &mut Vec<LivePlan>) {
    out.clear();
    for (slot, flight) in driver.table.flights.iter().enumerate() {
        if flight.key.kind == oa_flight::KEY_FREE || !plan_view_live(flight, &centre) {
            continue;
        }
        let Ok(slot) = u32::try_from(slot) else {
            break;
        };
        out.push(LivePlan {
            slot,
            address: if flight.address <= ICAO_ADDRESS_MAX {
                flight.address
            } else {
                0
            },
            code: flight.beacon,
            underway: underway(flight, &centre),
        });
    }
}
