//! The flight driver as a copy, and as bytes, the table, the point-outs and the code bank in it (OA-REG-152).
//! The reader is given a driver made for the run's configuration, with the bank of the run's file.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{
    bank_decode, bank_encode, flight_key_decode, flight_key_encode, flights_decode, flights_encode,
    po_decode, po_encode,
};

use super::{FlightDriver, FlightDriverStats};
use crate::state_column::{column_decode, column_encode};

/// Owned checkpoint; fixed buffer reservations are retained.
pub(crate) fn checkpoint_clone(driver: &FlightDriver) -> Result<FlightDriver, String> {
    let mut table = driver.table.clone();
    table.flights =
        crate::checkpoint::clone_vec(&driver.table.flights, driver.table.flights.capacity())?;
    table.free = crate::checkpoint::clone_vec(&driver.table.free, driver.table.free.capacity())?;
    table.refusals =
        crate::checkpoint::clone_vec(&driver.table.refusals, driver.table.refusals.capacity())?;
    table.conflicts =
        crate::checkpoint::clone_vec(&driver.table.conflicts, driver.table.conflicts.capacity())?;
    table.removals =
        crate::checkpoint::clone_vec(&driver.table.removals, driver.table.removals.capacity())?;
    Ok(FlightDriver {
        table,
        stats: driver.stats,
        feed_breaks: driver.feed_breaks,
        last_receipt_ns: driver.last_receipt_ns,
        capacity: driver.capacity,
        bank: driver.bank.clone(),
        unplaced: driver.unplaced.clone(),
        pointouts: driver.pointouts.clone(),
        walk_due: driver.walk_due,
        entered: driver.entered.clone(),
        silent_removals: driver.silent_removals,
        quiet_ms: driver.quiet_ms,
        feed: driver.feed,
        memory: driver.memory.clone(),
        terminal: driver.terminal.clone(),
    })
}

fn stats_encode(stats: &FlightDriverStats, enc: &mut Enc) {
    let FlightDriverStats {
        events_seen,
        flight_events,
        adapter_refusals,
        invalid_timestamps,
        source_mismatch_refusals,
        timestamp_precision_refusals,
        event_order_refusals,
        future_snapshot_refusals,
        unknown_centre_queries,
        unknown_flight_queries,
        anonymous_address_queries,
        output_capacity_refusals,
        owner_change_requires_take,
        feed_owner_changes,
        altitude_forms_not_carried,
        accepting_unit_mismatches,
        taking_unit_mismatches,
        offers_without_owner,
        failing_unit_mismatches,
        retirements_consumed,
        beacon_codes_refused,
    } = stats;
    for value in [
        events_seen,
        flight_events,
        adapter_refusals,
        invalid_timestamps,
        source_mismatch_refusals,
        timestamp_precision_refusals,
        event_order_refusals,
        future_snapshot_refusals,
        unknown_centre_queries,
        unknown_flight_queries,
        anonymous_address_queries,
        output_capacity_refusals,
        owner_change_requires_take,
        feed_owner_changes,
        altitude_forms_not_carried,
        accepting_unit_mismatches,
        taking_unit_mismatches,
        offers_without_owner,
        failing_unit_mismatches,
        retirements_consumed,
        beacon_codes_refused,
    ] {
        enc.u64(*value);
    }
}

fn stats_decode(dec: &mut Dec<'_>) -> Result<FlightDriverStats, CodecError> {
    Ok(FlightDriverStats {
        events_seen: dec.u64()?,
        flight_events: dec.u64()?,
        adapter_refusals: dec.u64()?,
        invalid_timestamps: dec.u64()?,
        source_mismatch_refusals: dec.u64()?,
        timestamp_precision_refusals: dec.u64()?,
        event_order_refusals: dec.u64()?,
        future_snapshot_refusals: dec.u64()?,
        unknown_centre_queries: dec.u64()?,
        unknown_flight_queries: dec.u64()?,
        anonymous_address_queries: dec.u64()?,
        output_capacity_refusals: dec.u64()?,
        owner_change_requires_take: dec.u64()?,
        feed_owner_changes: dec.u64()?,
        altitude_forms_not_carried: dec.u64()?,
        accepting_unit_mismatches: dec.u64()?,
        taking_unit_mismatches: dec.u64()?,
        offers_without_owner: dec.u64()?,
        failing_unit_mismatches: dec.u64()?,
        retirements_consumed: dec.u64()?,
        beacon_codes_refused: dec.u64()?,
    })
}

/// Appends the driver's state.
pub(crate) fn flight_driver_encode(driver: &FlightDriver, enc: &mut Enc) {
    let FlightDriver {
        table,
        stats,
        feed_breaks,
        last_receipt_ns,
        capacity,
        bank,
        unplaced,
        pointouts,
        walk_due,
        entered,
        silent_removals,
        // The session's rules give it, and a state is of the present rules.
        quiet_ms: _,
        feed,
        memory,
        terminal,
    } = driver;
    enc.usize(*capacity);
    flights_encode(table, enc);
    stats_encode(stats, enc);
    for value in feed_breaks {
        enc.u64(*value);
    }
    enc.bool(last_receipt_ns.is_some());
    enc.i64(last_receipt_ns.unwrap_or(0));
    enc.bool(bank.is_some());
    if let Some(bank) = bank {
        bank_encode(bank, enc);
    }
    column_encode(enc, unplaced, |e, key| flight_key_encode(&key, e));
    po_encode(pointouts, enc);
    enc.bool(*walk_due);
    column_encode(enc, entered, |e, gufi| e.u128(gufi));
    enc.u64(*silent_removals);
    enc.i64(feed.last_ms);
    enc.i64(feed.back_ms);
    memory.encode(enc);
    terminal.encode(enc);
}

/// Reads into `driver`, new for this configuration, what [`flight_driver_encode`] wrote. After a
/// refusal the driver is not to be used.
pub(crate) fn flight_driver_decode(
    driver: &mut FlightDriver,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    refuse_unless(dec.usize()? == driver.capacity, "config")?;
    let cfg = driver.table.cfg;
    driver.table = flights_decode(&cfg, dec)?;
    driver.stats = stats_decode(dec)?;
    for count in &mut driver.feed_breaks {
        *count = dec.u64()?;
    }
    let received = dec.bool()?;
    let receipt_ns = dec.i64()?;
    driver.last_receipt_ns = received.then_some(receipt_ns);
    refuse_unless(dec.bool()? == driver.bank.is_some(), "bank")?;
    if let Some(bank) = driver.bank.as_mut() {
        bank_decode(bank, dec)?;
    }
    let waiting = 0..=driver.capacity;
    column_decode(
        dec,
        &mut driver.unplaced,
        waiting,
        "unplaced",
        flight_key_decode,
    )?;
    driver.pointouts = po_decode(dec)?;
    driver.walk_due = dec.bool()?;
    let entered = 0..=driver.capacity;
    column_decode(dec, &mut driver.entered, entered, "entered", Dec::u128)?;
    driver.silent_removals = dec.u64()?;
    driver.feed.last_ms = dec.i64()?;
    driver.feed.back_ms = dec.i64()?;
    driver.memory.decode(dec)?;
    driver.terminal.decode(driver.capacity, dec)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::flight::{flight_driver_new, FlightDriverConfig};

    fn driver(flight_capacity: usize) -> FlightDriver {
        flight_driver_new(FlightDriverConfig {
            flight_capacity,
            refusal_log_capacity: 4,
            conflict_log_capacity: 4,
        })
        .unwrap()
    }

    // REQ: OA-REG-152
    #[test]
    fn a_driver_refuses_another_capacity_and_more_waiting_flights_than_it_holds() {
        let written = |driver: &FlightDriver| {
            let mut enc = Enc::new();
            flight_driver_encode(driver, &mut enc);
            enc.bytes
        };
        let read = |flight_capacity, bytes: &[u8]| {
            flight_driver_decode(&mut driver(flight_capacity), &mut Dec::new(bytes))
        };
        let mut live = driver(2);
        assert_eq!(read(2, &written(&live)), Ok(()));
        assert_eq!(
            read(3, &written(&live)),
            Err(CodecError::BadValue("config"))
        );
        live.unplaced = vec![oa_flight::key_gufi(1); 3];
        assert_eq!(
            read(2, &written(&live)),
            Err(CodecError::BadValue("unplaced"))
        );
    }
}
