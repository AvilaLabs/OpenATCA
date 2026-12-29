//! The flight record, the point-out book and the code bank as bytes. Each reader is given what the
//! run is configured with and refuses, by field name, bytes that do not fit it. Every type is
//! taken apart with no `..`, so a new field does not compile until it is written here or named as
//! rebuilt. The route types of [`crate::trajectory`] that a route store holds are written here too.
//! Core (pure).

use alloc::{vec, vec::Vec};
use core::ops::RangeInclusive;

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use crate::beacon::{bank_check, bank_size, set_bit, CodeBank, CODE_MAX, WORDS};
use crate::index::{hash_addr, hash_key, hash_tfms, index_insert};
use crate::pointout::{po_check, po_new, PoState, PoSubject, PointOut, PointOutBook, FREE};
use crate::table::{flights_check, flights_new, slot_of_key, tfms_complete};
use crate::trajectory;
use crate::types::{
    Alt, Conflict, Flight, FlightConfig, FlightError, FlightKey, FlightStats, FlightTable, Refusal,
    Removal, Stamp, View, FLIGHT_FREE, KEY_FREE,
};

/// Writes `column`: its length, then each value.
fn column_encode<T: Copy>(enc: &mut Enc, column: &[T], one: impl Fn(&mut Enc, T)) {
    enc.usize(column.len());
    for value in column {
        one(enc, *value);
    }
}

/// Reads a column into `into`, in the room `into` already has: a length outside `allowed` is
/// refused as `field`.
fn column_decode<'a, T>(
    dec: &mut Dec<'a>,
    into: &mut Vec<T>,
    allowed: RangeInclusive<usize>,
    field: &'static str,
    one: impl Fn(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<(), CodecError> {
    let len = dec.usize()?;
    if !allowed.contains(&len) {
        return Err(CodecError::BadValue(field));
    }
    into.clear();
    for _ in 0..len {
        into.push(one(dec)?);
    }
    Ok(())
}

/// Appends a flight key.
pub fn flight_key_encode(key: &FlightKey, enc: &mut Enc) {
    let FlightKey {
        gufi,
        callsign,
        dep,
        arr,
        kind,
    } = key;
    enc.u128(*gufi);
    enc.raw(callsign);
    enc.raw(dep);
    enc.raw(arr);
    enc.u8(*kind);
}

/// The key [`flight_key_encode`] wrote.
pub fn flight_key_decode(dec: &mut Dec<'_>) -> Result<FlightKey, CodecError> {
    Ok(FlightKey {
        gufi: dec.u128()?,
        callsign: dec.arr()?,
        dep: dec.arr()?,
        arr: dec.arr()?,
        kind: dec.u8()?,
    })
}

fn alt_encode(alt: Alt, enc: &mut Enc) {
    let Alt { form, a_ft, b_ft } = alt;
    enc.u8(form);
    enc.i32(a_ft);
    enc.i32(b_ft);
}

fn alt_decode(dec: &mut Dec<'_>) -> Result<Alt, CodecError> {
    Ok(Alt {
        form: dec.u8()?,
        a_ft: dec.i32()?,
        b_ft: dec.i32()?,
    })
}

fn stamp_encode(stamp: Stamp, enc: &mut Enc) {
    let Stamp {
        ts_ms,
        avail_ms,
        msg,
    } = stamp;
    enc.i64(ts_ms);
    enc.i64(avail_ms);
    enc.u64(msg);
}

fn stamp_decode(dec: &mut Dec<'_>) -> Result<Stamp, CodecError> {
    Ok(Stamp {
        ts_ms: dec.i64()?,
        avail_ms: dec.i64()?,
        msg: dec.u64()?,
    })
}

fn flight_encode(flight: &Flight, enc: &mut Enc) {
    let Flight {
        key,
        assigned,
        interim,
        requested,
        assigned_fix,
        owner,
        ho_state,
        ho_from,
        ho_to,
        ho_accepted_by,
        ho_fed,
        rvsm,
        address,
        addr_next,
        tfms_next,
        callsign,
        dep,
        arr,
        n_views,
        doubt,
        aircraft_type,
        beacon,
        views,
        stamps,
        ops_applied,
        last_avail_ms,
    } = flight;
    flight_key_encode(key, enc);
    for alt in [assigned, interim, requested] {
        alt_encode(*alt, enc);
    }
    enc.raw(assigned_fix);
    enc.raw(owner);
    enc.u8(*ho_state);
    enc.raw(ho_from);
    enc.raw(ho_to);
    enc.raw(ho_accepted_by);
    enc.u8(*ho_fed);
    enc.u8(*rvsm);
    enc.u32(*address);
    enc.u32(*addr_next);
    enc.u32(*tfms_next);
    enc.raw(callsign);
    enc.raw(dep);
    enc.raw(arr);
    enc.u8(*n_views);
    enc.u8(*doubt);
    enc.raw(aircraft_type);
    enc.u16(*beacon);
    for view in views {
        let View {
            centre,
            state,
            plan_id,
            stamp,
        } = view;
        enc.raw(centre);
        enc.u8(*state);
        enc.raw(plan_id);
        stamp_encode(*stamp, enc);
    }
    for stamp in stamps {
        stamp_encode(*stamp, enc);
    }
    enc.u32(*ops_applied);
    enc.i64(*last_avail_ms);
}

fn flight_decode(dec: &mut Dec<'_>) -> Result<Flight, CodecError> {
    let mut flight = Flight {
        key: flight_key_decode(dec)?,
        assigned: alt_decode(dec)?,
        interim: alt_decode(dec)?,
        requested: alt_decode(dec)?,
        assigned_fix: dec.arr()?,
        owner: dec.arr()?,
        ho_state: dec.u8()?,
        ho_from: dec.arr()?,
        ho_to: dec.arr()?,
        ho_accepted_by: dec.arr()?,
        ho_fed: dec.u8()?,
        rvsm: dec.u8()?,
        address: dec.u32()?,
        addr_next: dec.u32()?,
        tfms_next: dec.u32()?,
        callsign: dec.arr()?,
        dep: dec.arr()?,
        arr: dec.arr()?,
        n_views: dec.u8()?,
        doubt: dec.u8()?,
        aircraft_type: dec.arr()?,
        beacon: dec.u16()?,
        ..FLIGHT_FREE
    };
    for view in &mut flight.views {
        *view = View {
            centre: dec.arr()?,
            state: dec.u8()?,
            plan_id: dec.arr()?,
            stamp: stamp_decode(dec)?,
        };
    }
    for stamp in &mut flight.stamps {
        *stamp = stamp_decode(dec)?;
    }
    flight.ops_applied = dec.u32()?;
    flight.last_avail_ms = dec.i64()?;
    Ok(flight)
}

fn config_encode(cfg: &FlightConfig, enc: &mut Enc) {
    let FlightConfig {
        capacity,
        lag_floor_ms,
        max_future_ms,
        refusal_log,
        conflict_log,
        removal_log,
    } = cfg;
    enc.usize(*capacity);
    enc.i64(*lag_floor_ms);
    enc.i64(*max_future_ms);
    enc.usize(*refusal_log);
    enc.usize(*conflict_log);
    enc.usize(*removal_log);
}

fn config_decode(dec: &mut Dec<'_>) -> Result<FlightConfig, CodecError> {
    Ok(FlightConfig {
        capacity: dec.usize()?,
        lag_floor_ms: dec.i64()?,
        max_future_ms: dec.i64()?,
        refusal_log: dec.usize()?,
        conflict_log: dec.usize()?,
        removal_log: dec.usize()?,
    })
}

fn stats_encode(stats: &FlightStats, enc: &mut Enc) {
    let FlightStats {
        ops,
        applied,
        unchanged,
        refused,
        lag_raised,
        clock_held,
        created,
        removed,
        removals_blocked,
        views_added,
        reinstated,
        handoffs_completed,
        handoffs_implicit,
        handoffs_retracted,
        handoffs_failed,
        handoff_clears_skipped,
        conflicts,
        refusals_unlisted,
        conflicts_unlisted,
    } = stats;
    for value in [
        ops,
        applied,
        unchanged,
        lag_raised,
        clock_held,
        created,
        removed,
        removals_blocked,
        views_added,
        reinstated,
        handoffs_completed,
        handoffs_implicit,
        handoffs_retracted,
        handoffs_failed,
        handoff_clears_skipped,
        refusals_unlisted,
        conflicts_unlisted,
    ] {
        enc.u64(*value);
    }
    for value in refused.iter().chain(conflicts) {
        enc.u64(*value);
    }
}

fn stats_decode(dec: &mut Dec<'_>) -> Result<FlightStats, CodecError> {
    Ok(FlightStats {
        ops: dec.u64()?,
        applied: dec.u64()?,
        unchanged: dec.u64()?,
        lag_raised: dec.u64()?,
        clock_held: dec.u64()?,
        created: dec.u64()?,
        removed: dec.u64()?,
        removals_blocked: dec.u64()?,
        views_added: dec.u64()?,
        reinstated: dec.u64()?,
        handoffs_completed: dec.u64()?,
        handoffs_implicit: dec.u64()?,
        handoffs_retracted: dec.u64()?,
        handoffs_failed: dec.u64()?,
        handoff_clears_skipped: dec.u64()?,
        refusals_unlisted: dec.u64()?,
        conflicts_unlisted: dec.u64()?,
        refused: dec.u64s()?,
        conflicts: dec.u64s()?,
    })
}

fn refusal_encode(refusal: Refusal, enc: &mut Enc) {
    let Refusal {
        key,
        ts_ms,
        avail_ms,
        msg,
        op,
        reason,
        state,
    } = refusal;
    flight_key_encode(&key, enc);
    enc.i64(ts_ms);
    enc.i64(avail_ms);
    enc.u64(msg);
    enc.u8(op);
    enc.u8(reason);
    enc.u8(state);
}

fn refusal_decode(dec: &mut Dec<'_>) -> Result<Refusal, CodecError> {
    Ok(Refusal {
        key: flight_key_decode(dec)?,
        ts_ms: dec.i64()?,
        avail_ms: dec.i64()?,
        msg: dec.u64()?,
        op: dec.u8()?,
        reason: dec.u8()?,
        state: dec.u8()?,
    })
}

fn conflict_encode(conflict: Conflict, enc: &mut Enc) {
    let Conflict {
        a,
        b,
        ts_ms,
        msg,
        kind,
    } = conflict;
    flight_key_encode(&a, enc);
    flight_key_encode(&b, enc);
    enc.i64(ts_ms);
    enc.u64(msg);
    enc.u8(kind);
}

fn conflict_decode(dec: &mut Dec<'_>) -> Result<Conflict, CodecError> {
    Ok(Conflict {
        a: flight_key_decode(dec)?,
        b: flight_key_decode(dec)?,
        ts_ms: dec.i64()?,
        msg: dec.u64()?,
        kind: dec.u8()?,
    })
}

fn removal_encode(removal: Removal, enc: &mut Enc) {
    let Removal {
        key,
        at_ms,
        last_avail_ms,
        reason,
        state,
    } = removal;
    flight_key_encode(&key, enc);
    enc.i64(at_ms);
    enc.i64(last_avail_ms);
    enc.u8(reason);
    enc.u8(state);
}

fn removal_decode(dec: &mut Dec<'_>) -> Result<Removal, CodecError> {
    Ok(Removal {
        key: flight_key_decode(dec)?,
        at_ms: dec.i64()?,
        last_avail_ms: dec.i64()?,
        reason: dec.u8()?,
        state: dec.u8()?,
    })
}

/// Appends the table's state. Not written: the three indexes, which the flights and their links
/// say again.
pub fn flights_encode(table: &FlightTable, enc: &mut Enc) {
    let FlightTable {
        cfg,
        flights,
        free,
        by_key: _,
        by_addr: _,
        by_tfms: _,
        clock_ms,
        stats,
        refusals,
        conflicts,
        removals,
    } = table;
    config_encode(cfg, enc);
    enc.usize(flights.len());
    for flight in flights {
        flight_encode(flight, enc);
    }
    column_encode(enc, free, Enc::u32);
    enc.i64(*clock_ms);
    stats_encode(stats, enc);
    column_encode(enc, refusals, |e, r| refusal_encode(r, e));
    column_encode(enc, conflicts, |e, c| conflict_encode(c, e));
    column_encode(enc, removals, |e, r| removal_encode(r, e));
}

/// The table [`flights_encode`] wrote, for the configuration it was written under. It passes
/// [`flights_check`], or the bytes are refused by the invariant that does not hold.
pub fn flights_decode(cfg: &FlightConfig, dec: &mut Dec<'_>) -> Result<FlightTable, CodecError> {
    refuse_unless(config_decode(dec)? == *cfg, "config")?;
    let mut table = flights_new(cfg).map_err(|_| CodecError::BadValue("config"))?;
    let written = dec.usize()?;
    refuse_unless(written <= cfg.capacity, "flights")?;
    for _ in 0..written {
        let flight = flight_decode(dec)?;
        table.flights.push(flight);
    }
    column_decode(dec, &mut table.free, 0..=cfg.capacity, "free", Dec::u32)?;
    let mut seen = vec![false; cfg.capacity];
    for &slot in &table.free {
        let first = seen
            .get_mut(slot as usize)
            .is_some_and(|seen| !core::mem::replace(seen, true));
        refuse_unless(first, "free")?;
    }
    table.clock_ms = dec.i64()?;
    table.stats = stats_decode(dec)?;
    let logs = 0..=cfg.refusal_log;
    column_decode(dec, &mut table.refusals, logs, "refusals", refusal_decode)?;
    let logs = 0..=cfg.conflict_log;
    column_decode(
        dec,
        &mut table.conflicts,
        logs,
        "conflicts",
        conflict_decode,
    )?;
    let logs = 0..=cfg.removal_log;
    column_decode(dec, &mut table.removals, logs, "removals", removal_decode)?;
    index_again(&mut table)?;
    flights_check(&table).map_err(|error| match error {
        FlightError::Config(what) | FlightError::Invariant(what) => CodecError::BadValue(what),
    })?;
    Ok(table)
}

/// Builds the three indexes from the flights. The head of a chain of claimants is the flight no
/// other one links to.
fn index_again(table: &mut FlightTable) -> Result<(), CodecError> {
    let written = table.flights.len();
    let (mut addr_linked, mut tfms_linked) = (vec![false; written], vec![false; written]);
    for slot in 0..written {
        let Some(flight) = table.flights.get(slot).copied() else {
            break;
        };
        if flight.key.kind == KEY_FREE {
            continue;
        }
        refuse_unless(slot_of_key(table, &flight.key).is_none(), "flights.key")?;
        let number = u32::try_from(slot).map_err(|_| CodecError::BadValue("flights"))?;
        let filed = index_insert(&mut table.by_key, hash_key(&flight.key), number);
        refuse_unless(filed, "flights")?;
        for (next, linked, field) in [
            (flight.addr_next, &mut addr_linked, "flights.addr_next"),
            (flight.tfms_next, &mut tfms_linked, "flights.tfms_next"),
        ] {
            if next != 0 {
                let linked = linked.get_mut(next as usize - 1);
                *linked.ok_or(CodecError::BadValue(field))? = true;
            }
        }
    }
    for (slot, flight) in table.flights.iter().enumerate() {
        if flight.key.kind == KEY_FREE {
            continue;
        }
        let number = u32::try_from(slot).map_err(|_| CodecError::BadValue("flights"))?;
        if flight.address != 0 && addr_linked.get(slot) == Some(&false) {
            let hash = hash_addr(flight.address);
            refuse_unless(
                index_insert(&mut table.by_addr, hash, number),
                "flights.address",
            )?;
        }
        if tfms_complete(flight) && tfms_linked.get(slot) == Some(&false) {
            let hash = hash_tfms(&flight.callsign, &flight.dep, &flight.arr);
            refuse_unless(
                index_insert(&mut table.by_tfms, hash, number),
                "flights.callsign",
            )?;
        }
    }
    Ok(())
}

/// Appends the book: each slot, free or open.
pub fn po_encode(book: &PointOutBook, enc: &mut Enc) {
    let PointOutBook { slots } = book;
    enc.usize(slots.len());
    for slot in slots {
        let PointOut {
            subject,
            from,
            to,
            requested_ms,
            state,
            handoff,
        } = slot;
        let PoSubject {
            gufi,
            address,
            centre,
            plan_id,
        } = subject;
        // A book holds only free and open slots (`po_check`), and a free one is blank.
        let open = *state != PoState::None;
        enc.bool(open);
        if open {
            enc.u128(*gufi);
            enc.u32(*address);
            enc.raw(centre);
            enc.raw(plan_id);
            enc.raw(from);
            enc.raw(to);
            enc.i64(*requested_ms);
            enc.u8(*handoff);
        }
    }
}

/// The book [`po_encode`] wrote.
pub fn po_decode(dec: &mut Dec<'_>) -> Result<PointOutBook, CodecError> {
    let mut book = po_new();
    refuse_unless(dec.usize()? == book.slots.len(), "pointouts")?;
    for slot in &mut book.slots {
        *slot = if dec.bool()? {
            PointOut {
                subject: PoSubject {
                    gufi: dec.u128()?,
                    address: dec.u32()?,
                    centre: dec.arr()?,
                    plan_id: dec.arr()?,
                },
                from: dec.arr()?,
                to: dec.arr()?,
                requested_ms: dec.i64()?,
                state: PoState::Open,
                handoff: dec.u8()?,
            }
        } else {
            FREE
        };
    }
    refuse_unless(po_check(&book), "pointouts")?;
    Ok(book)
}

/// Appends what the bank has issued, in its order. Not written: the codes it may issue, which the
/// bank's file gives.
pub fn bank_encode(bank: &CodeBank, enc: &mut Enc) {
    let CodeBank {
        issuable: _,
        // The holders' codes.
        held: _,
        n_issuable: _,
        holders,
        cursor,
        stats,
    } = bank;
    enc.usize(holders.len());
    for (key, code) in holders {
        flight_key_encode(key, enc);
        enc.u16(*code);
    }
    enc.u16(*cursor);
    let crate::beacon::BankStats {
        assigned,
        returned,
        refused_exhausted,
        refused_no_live_flight,
    } = stats;
    for value in [
        assigned,
        returned,
        refused_exhausted,
        refused_no_live_flight,
    ] {
        enc.u64(*value);
    }
}

/// Reads into `bank`, parsed from the same file, what [`bank_encode`] wrote. After a refusal the
/// bank is not to be used.
pub fn bank_decode(bank: &mut CodeBank, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let held = dec.usize()?;
    refuse_unless(held <= bank_size(bank), "bank.holders")?;
    bank.holders.clear();
    bank.held = [0; WORDS];
    for _ in 0..held {
        let key = flight_key_decode(dec)?;
        let code = dec.u16()?;
        let again = bank.holders.iter().any(|holder| holder.0 == key);
        refuse_unless(!again, "bank.holders")?;
        set_bit(&mut bank.held, code, true);
        bank.holders.push((key, code));
    }
    refuse_unless(bank_check(bank), "bank.holders")?;
    bank.cursor = dec.u16()?;
    refuse_unless(bank.cursor <= CODE_MAX, "bank.cursor")?;
    bank.stats.assigned = dec.u64()?;
    bank.stats.returned = dec.u64()?;
    bank.stats.refused_exhausted = dec.u64()?;
    bank.stats.refused_no_live_flight = dec.u64()?;
    Ok(())
}

/// Appends the key of a route.
pub fn route_key_encode(key: &trajectory::FlightKey, enc: &mut Enc) {
    let trajectory::FlightKey {
        gufi,
        aircraft_address,
        centre,
        plan_id,
    } = key;
    enc.raw(gufi);
    enc.u32(*aircraft_address);
    enc.raw(centre);
    enc.raw(plan_id);
}

/// The key [`route_key_encode`] wrote.
pub fn route_key_decode(dec: &mut Dec<'_>) -> Result<trajectory::FlightKey, CodecError> {
    Ok(trajectory::FlightKey {
        gufi: dec.arr()?,
        aircraft_address: dec.u32()?,
        centre: dec.arr()?,
        plan_id: dec.arr()?,
    })
}

/// Appends what says which revision of a route is held.
pub fn evidence_encode(evidence: &trajectory::RevisionEvidence, enc: &mut Enc) {
    let trajectory::RevisionEvidence {
        source_ms,
        available_ms,
        message_id,
        payload_sha256,
        key,
        // Always zero.
        reserved: _,
    } = evidence;
    enc.i64(*source_ms);
    enc.i64(*available_ms);
    enc.u64(*message_id);
    enc.raw(payload_sha256);
    route_key_encode(key, enc);
}

/// The evidence [`evidence_encode`] wrote.
pub fn evidence_decode(dec: &mut Dec<'_>) -> Result<trajectory::RevisionEvidence, CodecError> {
    Ok(trajectory::RevisionEvidence {
        source_ms: dec.i64()?,
        available_ms: dec.i64()?,
        message_id: dec.u64()?,
        payload_sha256: dec.arr()?,
        key: route_key_decode(dec)?,
        reserved: [0; 4],
    })
}

/// Appends a route's active cursor.
pub fn cursor_encode(cursor: &trajectory::ActiveRouteCursor, enc: &mut Enc) {
    let trajectory::ActiveRouteCursor {
        source_ms,
        available_ms,
        message_id,
        route_payload_sha256,
        key,
        next_fix,
        // Always zero.
        reserved: _,
    } = cursor;
    enc.i64(*source_ms);
    enc.i64(*available_ms);
    enc.u64(*message_id);
    enc.raw(route_payload_sha256);
    route_key_encode(key, enc);
    let trajectory::FixIdentity {
        ident,
        region,
        scope,
        class,
    } = next_fix;
    for identifier in [ident, scope] {
        let trajectory::RouteIdentifier { len, bytes } = identifier;
        enc.u8(*len);
        enc.raw(bytes);
    }
    enc.raw(region);
    enc.u8(*class);
}

/// The cursor [`cursor_encode`] wrote.
pub fn cursor_decode(dec: &mut Dec<'_>) -> Result<trajectory::ActiveRouteCursor, CodecError> {
    let source_ms = dec.i64()?;
    let available_ms = dec.i64()?;
    let message_id = dec.u64()?;
    let route_payload_sha256 = dec.arr()?;
    let key = route_key_decode(dec)?;
    let mut identifier = || {
        Ok::<_, CodecError>(trajectory::RouteIdentifier {
            len: dec.u8()?,
            bytes: dec.arr()?,
        })
    };
    let (ident, scope) = (identifier()?, identifier()?);
    Ok(trajectory::ActiveRouteCursor {
        source_ms,
        available_ms,
        message_id,
        route_payload_sha256,
        key,
        next_fix: trajectory::FixIdentity {
            ident,
            region: dec.arr()?,
            scope,
            class: dec.u8()?,
        },
        reserved: [0; 5],
    })
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
