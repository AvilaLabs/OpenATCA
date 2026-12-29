//! What the session reads of the aircraft of a flight: its type and its RVSM statement.

use super::*;

/// The `RVSM_*` of an operation that states `said`.
pub(super) fn statement(said: Option<bool>) -> u8 {
    match said {
        Some(true) => oa_flight::RVSM_APPROVED,
        Some(false) => oa_flight::RVSM_NOT_APPROVED,
        None => oa_flight::RVSM_UNKNOWN,
    }
}

/// What the equipment suffix of the flight's plan states of RVSM: `None` when it states nothing.
pub(crate) fn flight_rvsm(driver: &FlightDriver, gufi: u128) -> Option<bool> {
    let flight = flight_get(&driver.table, &key_gufi(gufi))?;
    (flight.rvsm != oa_flight::RVSM_NOT_STATED).then_some(flight.rvsm == oa_flight::RVSM_APPROVED)
}

/// Whether the flight's center states it is not approved for RVSM.
pub(crate) fn flight_unapproved(driver: &FlightDriver, gufi: u128) -> bool {
    flight_rvsm(driver, gufi) == Some(false)
}

/// The aircraft type the flight table holds for a flight, `None` for none.
pub(crate) fn flight_aircraft_type(driver: &FlightDriver, gufi: u128) -> Option<[u8; 4]> {
    flight_get(&driver.table, &key_gufi(gufi))
        .map(|flight| flight.aircraft_type)
        .filter(|code| *code != [0; 4])
}

/// The aircraft type designator of each flight live at `centre` with an address, as
/// `(address, type)` sorted by address (OA-DSP-156). A flight is live at the centre as in
/// [`controlled_addresses`]. A flight that states no type gives all zero bytes, which the wake table
/// reads as no type. Two flights claiming one address with different types give all zero bytes
/// too: the type of an aircraft is never picked between two. `out` is the caller's buffer.
pub fn aircraft_types(driver: &FlightDriver, centre: [u8; 4], out: &mut Vec<(u32, [u8; 4])>) {
    out.clear();
    for flight in &driver.table.flights {
        if flight.key.kind != oa_flight::KEY_GUFI
            || flight.address == 0
            || flight.address > ICAO_ADDRESS_MAX
        {
            continue;
        }
        let live = driver.view_at(flight, centre).is_some_and(|view| {
            matches!(view.state, oa_flight::ST_ACTIVE | oa_flight::ST_DEPARTED)
        });
        if live {
            out.push((flight.address, flight.aircraft_type));
        }
    }
    out.sort_unstable();
    out.dedup_by(|later, kept| {
        if later.0 != kept.0 {
            return false;
        }
        if later.1 != kept.1 {
            kept.1 = [0; 4];
        }
        true
    });
}
