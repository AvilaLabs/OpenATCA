//! Retiring ended flights from the table, and marking when the session's key ledger may hold a
//! key that a reclaiming walk would free.

use oa_flight::{
    flight_get, flight_is_live, flights_make_room, flights_remove, FlightKey, Outcome, REM_RETIRED,
    ST_CANCELLED, ST_COMPLETED, ST_DROPPED,
};

use super::{give_waiting, FlightDriver};

/// Whether a walk of the key ledger could free anything.
pub(crate) fn flight_driver_walk_due(driver: &FlightDriver) -> bool {
    driver.walk_due
}

/// Makes the next reclaim walk the ledger whatever has happened, as a reference for the tests.
#[cfg(test)]
pub(crate) fn flight_driver_walk_force(driver: &mut FlightDriver) {
    driver.walk_due = true;
}

/// The ledger has been walked: every key left in it belongs to a live flight.
pub(crate) fn flight_driver_walk_done(driver: &mut FlightDriver) {
    driver.walk_due = false;
}

/// An applied operation that left its flight not live: the flight can be retired, and its key can
/// be in the ledger or about to be entered.
pub(super) fn note_applied(driver: &mut FlightDriver, key: &FlightKey, outcome: Outcome) {
    if outcome == Outcome::Applied
        && !flight_get(&driver.table, key).is_some_and(|f| flight_is_live(&f))
    {
        driver.walk_due = true;
    }
}

/// Retire one nonlive flight only after consuming the core's bounded removal-log row.
/// The returned core row is the regional caller's synchronous acknowledgement that identity,
/// removal time and terminal state were recorded before the table slot was freed.
pub(crate) fn flight_driver_remove_retired(
    driver: &mut FlightDriver,
    key: &FlightKey,
    at_ms: i64,
) -> Result<Option<oa_flight::Removal>, &'static str> {
    if !driver.table.removals.is_empty() {
        return Err("pending core removal row was not consumed");
    }
    let Some(flight) = flight_get(&driver.table, key) else {
        return Ok(None);
    };
    if flight_is_live(&flight) {
        return Ok(None);
    }
    if !flights_remove(&mut driver.table, key, at_ms, REM_RETIRED) {
        return Err("core refused retirement or removal log capacity");
    }
    consume_removal(driver, key, at_ms).map(Some)
}

/// Makes room for a live plan: removes the dropped flight silent the longest, if there is one
/// (OA-FLT-089).
pub(crate) fn flight_driver_make_room(
    driver: &mut FlightDriver,
    at_ms: i64,
) -> Result<Option<oa_flight::Removal>, &'static str> {
    if !driver.table.removals.is_empty() {
        return Err("pending core removal row was not consumed");
    }
    match flights_make_room(&mut driver.table, at_ms) {
        Some(key) => consume_removal(driver, &key, at_ms).map(Some),
        None => Ok(None),
    }
}

/// Takes the removal row of `key` from the core and gives back what the flight held.
pub(super) fn consume_removal(
    driver: &mut FlightDriver,
    key: &FlightKey,
    at_ms: i64,
) -> Result<oa_flight::Removal, &'static str> {
    // The key may be in the ledger with no flight behind it now.
    driver.walk_due = true;
    let Some(removal) = driver.table.removals.first().copied() else {
        return Err("core removed flight without a removal receipt");
    };
    if removal.key != *key || removal.at_ms != at_ms {
        return Err("core retirement receipt identity or time mismatch");
    }
    driver.table.removals.clear();
    if matches!(removal.state, ST_COMPLETED | ST_CANCELLED | ST_DROPPED) {
        driver.memory.end(key.gufi);
    }
    // What was entered went with the flight, and the list stays within the table's size.
    if let Ok(at) = driver.entered.binary_search(&key.gufi) {
        driver.entered.remove(at);
    }
    driver.terminal.forget(key.gufi);
    driver.stats.retirements_consumed = driver.stats.retirements_consumed.saturating_add(1);
    if let Some(bank) = driver.bank.as_mut() {
        oa_flight::bank_sync(bank, &driver.table);
        let table = &driver.table;
        driver
            .unplaced
            .retain(|key| flight_get(table, key).is_some_and(|f| flight_is_live(&f)));
        give_waiting(driver);
    }
    Ok(removal)
}
