//! Freeing the keys of ended flights from the session's full-key ledger.

use super::RegionalRuntime;
use crate::flight;

/// C7 budget for terminal-key retirement when the view ledger reaches its configured capacity.
const MAX_FLIGHT_KEY_RECLAIM_WORK: usize = flight::MAX_OFFLINE_DRIVER_FLIGHTS;
/// C7 worst-case hash probes for that retirement pass: at most two exact-key lookups per ledger
/// key, each bounded by the driver's exact `by_key.cells.len()` limit.
const MAX_FLIGHT_KEY_RECLAIM_PROBE_WORK: usize =
    MAX_FLIGHT_KEY_RECLAIM_WORK * 2 * flight::MAX_OFFLINE_DRIVER_KEY_INDEX_CELLS;

#[cfg(test)]
thread_local! {
    /// Walks of the ledger made on this thread.
    static WALKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Retires every flight of the ledger that is not live and drops the keys that have no flight.
pub(super) fn reclaim_retired_flight_keys(
    runtime: &mut RegionalRuntime,
    now_ms: i64,
) -> Result<(), String> {
    let len = runtime.known_flights.len();
    if len > MAX_FLIGHT_KEY_RECLAIM_WORK {
        return Err("flight-key retirement scan exceeded its C7 bound".into());
    }
    let probes_per_key = flight::flight_driver_key_index_cells(&runtime.flights);
    if probes_per_key > flight::MAX_OFFLINE_DRIVER_KEY_INDEX_CELLS {
        return Err("flight-key index exceeds its declared C7 probe bound".into());
    }
    let maximum_probe_work = len
        .checked_mul(probes_per_key)
        .and_then(|work| work.checked_mul(2))
        .ok_or("flight-key retirement probe-work counter overflow")?;
    if maximum_probe_work > MAX_FLIGHT_KEY_RECLAIM_PROBE_WORK {
        return Err("flight-key retirement probe-work budget exceeded".into());
    }
    // A walk that would free nothing is not made: with the table full this is reached for every
    // message that names a flight.
    if !flight::flight_driver_walk_due(&runtime.flights) {
        return Ok(());
    }
    #[cfg(test)]
    WALKS.with(|walks| walks.set(walks.get() + 1));
    let mut write = 0usize;
    for read in 0..len {
        if read >= MAX_FLIGHT_KEY_RECLAIM_WORK {
            return Err("flight-key retirement work budget exceeded".into());
        }
        let known = runtime
            .known_flights
            .get(read)
            .copied()
            .ok_or("flight-key retirement index invariant")?;
        let retired =
            flight::flight_driver_remove_retired(&mut runtime.flights, &known.key, now_ms)
                .map_err(|error| format!("flight-key retirement receipt: {error}"))?;
        if retired.is_none() && flight::flight_driver_has_key(&runtime.flights, known.key) {
            if write != read {
                let dest = runtime
                    .known_flights
                    .get_mut(write)
                    .ok_or("flight-key retirement destination invariant")?;
                *dest = known;
            }
            write = write
                .checked_add(1)
                .ok_or("flight-key retirement count overflow")?;
        }
    }
    runtime.known_flights.truncate(write);
    flight::flight_driver_walk_done(&mut runtime.flights);
    Ok(())
}

#[cfg(test)]
#[path = "key_reclaim_tests.rs"]
mod tests;
