//! The session's full-key ledger: a taken flight's key put into it, and the keys of ended flights freed.

use super::{
    drop_quiet_plan, event_flight_key, flight_key_search, flight_lease_max_age_ns,
    flight_source_is_current, KnownFlight, RegionalRuntime,
};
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

/// For an event the full table refuses: retires ended flights, then, for a live plan, gives it the
/// place of a dropped one (OA-FLT-089). Whether the table still refuses it.
pub(super) fn room_for_plan(
    runtime: &mut RegionalRuntime,
    event: &crate::input::NormalizedEvent,
) -> Result<bool, String> {
    let now_ms = event.receipt_ns / 1_000_000;
    reclaim_retired_flight_keys(runtime, now_ms)?;
    if flight::flight_table_capacity_refusal(&runtime.flights, event)
        && flight::flight_new_live_plan(&runtime.flights, event)
        && (flight::flight_driver_make_room(&mut runtime.flights, now_ms)
            .map_err(|error| format!("dropped flight removal receipt: {error}"))?
            .is_some()
            || give_a_quiet_plans_place(runtime, event, now_ms)?)
    {
        reclaim_retired_flight_keys(runtime, now_ms)?;
    }
    Ok(flight::flight_table_capacity_refusal(
        &runtime.flights,
        event,
    ))
}

/// With no dropped flight to give way, removes the plan quiet the longest (OA-FLT-092) and lists
/// it with the flights not taken, so that the strip counts it as one the session holds nothing of.
fn give_a_quiet_plans_place(
    runtime: &mut RegionalRuntime,
    event: &crate::input::NormalizedEvent,
    now_ms: i64,
) -> Result<bool, String> {
    let Some(key) = drop_quiet_plan(runtime, now_ms)? else {
        return Ok(false);
    };
    runtime.flights_not_taken.refused_key(key, event.receipt_ns);
    Ok(true)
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

/// Puts the key of a flight message that was applied into the ledger, or renews its receipt time.
pub(super) fn commit_flight_key(
    runtime: &mut RegionalRuntime,
    pending: Option<(oa_flight::FlightKey, usize)>,
    event: &crate::input::NormalizedEvent,
    outcome: flight::FlightApplyOutcome,
) -> Result<(), String> {
    let Some(key) = event_flight_key(event) else {
        return Ok(());
    };
    if outcome.adapter_refusal.is_some()
        || !matches!(outcome.operation, Some(oa_flight::Outcome::Applied))
    {
        return Ok(());
    }
    runtime.flights_not_taken.taken(&key);
    let source_current = flight_source_is_current(
        event.source_ns,
        event.input_receipt_ns,
        flight_lease_max_age_ns(runtime, event),
    );
    match pending {
        Some((pending_key, insert_at)) if pending_key == key => {
            runtime.known_flights.insert(
                insert_at,
                KnownFlight {
                    key,
                    last_consumed_receipt_ns: source_current.then_some(event.input_receipt_ns),
                },
            );
        }
        Some(_) => return Err("flight-key reservation does not match committed event".into()),
        None => {
            let index = match flight_key_search(&runtime.known_flights, key)? {
                Ok(index) => index,
                Err(_) => {
                    return Err("successful flight event missing from bounded key ledger".into());
                }
            };
            let known = runtime
                .known_flights
                .get_mut(index)
                .ok_or("successful flight key ledger index invariant")?;
            if source_current {
                known.last_consumed_receipt_ns = Some(event.input_receipt_ns);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "key_reclaim_tests.rs"]
pub(super) mod tests;
