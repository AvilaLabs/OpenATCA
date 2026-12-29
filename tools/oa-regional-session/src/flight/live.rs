//! The facility's live plans as the join reads them. Core: no allocation past the reserved room.

use super::{memory, plan_view_live, FlightDriver, ICAO_ADDRESS_MAX};
use crate::plan_join::{underway, LivePlan};
use oa_flight::flights_claiming_address;

/// Fills `out`, emptied first, with the plans the facility (the plan views of `centre`) holds live,
/// in table order: each one's place, its ICAO address (0 when none or anonymous) and its assigned
/// beacon code (0 when none), the code before it while that still counts at `now_ms`, and its
/// callsign. One walk of the table; nothing is counted. `out` is the caller's
/// reserved buffer (OA-FLT-083).
pub(crate) fn live_plans_into(
    driver: &FlightDriver,
    centre: [u8; 4],
    now_ms: i64,
    out: &mut Vec<LivePlan>,
) {
    out.clear();
    for (slot, flight) in driver.table.flights.iter().enumerate() {
        if flight.key.kind == oa_flight::KEY_FREE || !plan_view_live(driver, flight, centre) {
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
            code_before: memory::code_before(driver, flight.key.gufi, now_ms),
            callsign: flight.callsign,
            underway: underway(flight, &driver.source_of(flight.key.gufi, centre)),
            silence: driver.silence(flight, centre),
        });
    }
}

/// Whether the flight's last message is within the time a track lasts without a report.
pub(crate) fn flight_message_is_fresh(
    last_receipt_ns: Option<i64>,
    now_ns: i64,
    drop_after_ns: i64,
) -> bool {
    if now_ns < 0 || drop_after_ns < 0 {
        return false;
    }
    last_receipt_ns.is_some_and(|last| {
        last >= 0
            && last <= now_ns
            && now_ns
                .checked_sub(last)
                .is_some_and(|age| age <= drop_after_ns)
    })
}

/// Whether a flight plan is held for the address: a flight with it that is proposed, active or
/// departed (not ended). The session takes it as backing for a report of the address that begins a
/// track (OA-TRK-450). An address that is zero or anonymous is backed by nothing.
#[must_use]
pub fn address_has_flying_flight(driver: &FlightDriver, address: u32) -> bool {
    if address == 0 || address > ICAO_ADDRESS_MAX {
        return false;
    }
    let mut none = Vec::new();
    flights_claiming_address(&driver.table, address, &mut none, 0).flying > 0
}

/// Whether the flight of the address has an active status: `Some(true)` when a flight claiming it
/// holds a plan that is active or departed, `Some(false)` when flights claim it and none does
/// (cancelled, completed, dropped or only proposed), `None` when the table holds no flight for the
/// address at all, as for a VFR aircraft with no plan: it has no status to end (OA-CA-062).
#[must_use]
pub fn address_flight_active(driver: &FlightDriver, address: u32) -> Option<bool> {
    let mut flying = Vec::new();
    let claimants = flights_claiming_address(&driver.table, address, &mut flying, driver.capacity);
    (claimants.total > 0).then(|| {
        flying.iter().any(|flight| {
            flight
                .views
                .iter()
                .take(usize::from(flight.n_views))
                .any(|view| matches!(view.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED))
        })
    })
}

/// A live flight of `centre` as the meter times name it (`crate::meter`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct NamedFlight {
    pub(crate) key: oa_flight::FlightKey,
    pub(crate) plan_id: [u8; 12],
    pub(crate) callsign: [u8; 8],
    pub(crate) departure: [u8; 12],
    pub(crate) arrival: [u8; 12],
    pub(crate) address: u32,
}

/// What `centre` holds of a flight that is not over.
fn named_view(
    driver: &FlightDriver,
    flight: &oa_flight::Flight,
    centre: [u8; 4],
) -> Option<oa_flight::View> {
    driver.view_at(flight, centre).filter(|view| {
        !matches!(
            view.state,
            oa_flight::ST_COMPLETED | oa_flight::ST_CANCELLED | oa_flight::ST_DROPPED
        )
    })
}

/// Whether [`named_flights_into`] would list the flight of `key`.
pub(crate) fn flight_is_named(
    driver: &FlightDriver,
    centre: [u8; 4],
    key: &oa_flight::FlightKey,
) -> bool {
    oa_flight::flight_get(&driver.table, key)
        .is_some_and(|flight| named_view(driver, &flight, centre).is_some())
}

/// Fills `out`, emptied first, with the flights of `centre` that are not over, up to its room.
/// One walk of the table; nothing is counted.
pub(crate) fn named_flights_into(
    driver: &FlightDriver,
    centre: [u8; 4],
    out: &mut Vec<NamedFlight>,
) {
    out.clear();
    for flight in &driver.table.flights {
        if flight.key.kind == oa_flight::KEY_FREE || out.len() == out.capacity() {
            continue;
        }
        let Some(view) = named_view(driver, flight, centre) else {
            continue;
        };
        out.push(NamedFlight {
            key: flight.key,
            plan_id: view.plan_id,
            callsign: flight.callsign,
            departure: flight.dep,
            arrival: flight.arr,
            address: flight.address,
        });
    }
}
