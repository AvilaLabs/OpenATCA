//! The meter times of the FAA's metering publication (TBFM) on the session's flights
//! (OA-REG-159..162). Core: the room is reserved at the first row, and nothing is allocated after.
//!
//! Both times of a flight are at its route's scheduling fix, so that one point is compared with
//! itself; they are kept by the meter fix the publication's section names. A row that names no
//! flight of the session, or two, or contradicts the one it names, applies to none and is counted.

use crate::flight::live::{flight_is_named, named_flights_into, NamedFlight};
use crate::flight::FlightDriver;
use crate::input::{EventKind, NormalizedEvent};
use crate::session::ReceiptBatch;
use oa_display_interface as dif;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{flight_key_decode, flight_key_encode, FlightKey};
use oa_regional_input::meter::{Frozen, Meter, MeterChange, TIME_CLEARED, TIME_NOT_SENT};

/// A centre's metering that has said nothing for longer than this is silent, and its times are told
/// as stale. A standing time is often not said again for far longer; a centre's publication is not
/// that long quiet while it runs.
pub const SILENT_AFTER_S: i64 = 5 * 60;
/// Most centres whose publication is followed.
const CENTRES_MAX: usize = 32;
/// Most flights and fixes a frame lists, the earliest scheduled time of each fix first.
pub const LISTED_MAX: usize = 2048;
/// No time held.
const NONE: i64 = 0;
const SECOND_NS: i64 = 1_000_000_000;

/// Rows of the publication by what became of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub applied: u64,
    /// Named no flight of the session.
    pub unmatched: u64,
    /// Named two or more.
    pub ambiguous: u64,
    /// Named one by one name and denied it by another.
    pub contradicted: u64,
    /// Said a time or a deletion of one fix without naming the fix.
    pub no_fix: u64,
    /// Older than what is held for the flight at the fix.
    pub out_of_order: u64,
    /// A new flight and fix past the room.
    pub full: u64,
}

impl Counts {
    fn each(&mut self) -> [&mut u64; 7] {
        [
            &mut self.applied,
            &mut self.unmatched,
            &mut self.ambiguous,
            &mut self.contradicted,
            &mut self.no_fix,
            &mut self.out_of_order,
            &mut self.full,
        ]
    }
}

/// What one centre's metering holds of a flight at a meter fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub key: FlightKey,
    pub fix: [u8; 8],
    /// The centre.
    pub source: [u8; 4],
    /// All zero until the route has been heard.
    pub scheduling_fix: [u8; 8],
    pub callsign: [u8; 8],
    pub address: u32,
    /// Unix seconds at the scheduling fix; 0 none.
    pub sta_s: i64,
    pub eta_s: i64,
    /// Source time of the row that last said each time; a freeze word says the scheduled one.
    pub sta_heard_ns: i64,
    pub eta_heard_ns: i64,
    /// Source time of the newest row applied.
    pub heard_ns: i64,
    pub frozen: Frozen,
}

/// The session's meter times.
#[derive(Clone, Debug, Default)]
pub struct MeterTable {
    /// In the order of [`place`].
    held: Vec<Held>,
    /// The places of `held` with a scheduled time, by meter fix and then that time.
    listed: Vec<u32>,
    /// The flights of the cutoff being applied, in key order, and their places in the order of
    /// plan identifier and of callsign.
    names: Vec<NamedFlight>,
    by_plan: Vec<u32>,
    by_callsign: Vec<u32>,
    counts: Counts,
    /// Each centre heard, with the source time of its newest row, applied or not.
    heard: Vec<([u8; 4], i64)>,
}

type KeyOrder = (u8, u128, [u8; 8], [u8; 12], [u8; 12]);

fn key_order(key: &FlightKey) -> KeyOrder {
    (key.kind, key.gufi, key.callsign, key.dep, key.arr)
}

fn place(key: &FlightKey, fix: [u8; 8], source: [u8; 4]) -> (KeyOrder, [u8; 8], [u8; 4]) {
    (key_order(key), fix, source)
}

/// An airport as the publication and the flight feed both write it: the feed's four letters of the
/// contiguous states begin with a K the publication leaves off.
fn airport(name: &[u8]) -> [u8; 4] {
    let len = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    let name = name.get(..len).unwrap_or_default();
    let name = match name {
        [b'K', rest @ ..] if rest.len() == 3 => rest,
        _ => name,
    };
    let mut out = [0; 4];
    for (slot, byte) in out.iter_mut().zip(name) {
        *slot = *byte;
    }
    out
}

/// Whether two names can be of one flight: equal, or one of them not stated.
fn agree<const N: usize>(a: [u8; N], b: [u8; N]) -> bool {
    a == [0; N] || b == [0; N] || a == b
}

fn nothing_contradicts(flight: &NamedFlight, row: &Meter) -> bool {
    agree(flight.callsign, row.callsign)
        && agree(airport(&flight.departure), airport(&row.departure))
        && agree(airport(&flight.arrival), airport(&row.arrival))
}

enum Miss {
    None,
    Two,
    Contradicted,
}

/// The flights of `order`, which is sorted by `name`, whose name is `wanted`.
fn run<'a>(
    names: &'a [NamedFlight],
    order: &'a [u32],
    wanted: [u8; 12],
    name: impl Fn(&NamedFlight) -> [u8; 12],
) -> impl Iterator<Item = &'a NamedFlight> {
    let at = move |i: &u32| names.get(*i as usize).map(&name).unwrap_or_default();
    let from = order.partition_point(|i| at(i) < wanted);
    order
        .get(from..)
        .unwrap_or_default()
        .iter()
        .take_while(move |i| at(i) == wanted)
        .filter_map(|i| names.get(*i as usize))
}

fn widened(callsign: [u8; 8]) -> [u8; 12] {
    let mut out = [0; 12];
    for (slot, byte) in out.iter_mut().zip(callsign) {
        *slot = byte;
    }
    out
}

/// The flight a row names: by its plan identifier; else by callsign and airport pair; else by
/// callsign alone. Never the nearest of several.
fn resolve<'a>(table: &'a MeterTable, row: &Meter) -> Result<&'a NamedFlight, Miss> {
    let names = table.names.as_slice();
    let only = |found: &mut dyn Iterator<Item = &'a NamedFlight>| {
        let first = found.next()?;
        Some(match found.next() {
            Some(_) => Err(Miss::Two),
            None if nothing_contradicts(first, row) => Ok(first),
            None => Err(Miss::Contradicted),
        })
    };
    if row.plan_id != [0; 12] {
        let mut by_plan = run(names, &table.by_plan, row.plan_id, |f| f.plan_id);
        if let Some(found) = only(&mut by_plan) {
            return found;
        }
    }
    if row.callsign == [0; 8] {
        return Err(Miss::None);
    }
    let wanted = widened(row.callsign);
    let called = || run(names, &table.by_callsign, wanted, |f| widened(f.callsign));
    let (departure, arrival) = (airport(&row.departure), airport(&row.arrival));
    if departure != [0; 4] && arrival != [0; 4] {
        let mut pair = called()
            .filter(|f| airport(&f.departure) == departure && airport(&f.arrival) == arrival);
        if let Some(found) = only(&mut pair) {
            return found;
        }
    }
    only(&mut called()).unwrap_or(Err(Miss::None))
}

/// Puts `said` of a time into what is held.
fn take_time(said: i64, held: &mut i64, heard_ns: &mut i64, source_ns: i64) {
    if said == TIME_NOT_SENT {
        return;
    }
    *held = if said == TIME_CLEARED { NONE } else { said };
    *heard_ns = source_ns;
}

fn set(table: &mut MeterTable, flight: NamedFlight, row: &Meter, source_ns: i64, room: usize) {
    let at = place(&flight.key, row.fix, row.source);
    let found = table
        .held
        .binary_search_by_key(&at, |h| place(&h.key, h.fix, h.source));
    let index = match found {
        Ok(index) => index,
        Err(index) => {
            let says_nothing = row.sta_s <= NONE
                && row.eta_s <= NONE
                && row.frozen == Frozen::NotStated
                && row.scheduling_fix == [0; 8];
            if says_nothing {
                return;
            }
            if table.held.len() >= room {
                table.counts.full = table.counts.full.saturating_add(1);
                return;
            }
            let blank = Held {
                key: flight.key,
                fix: row.fix,
                source: row.source,
                scheduling_fix: [0; 8],
                callsign: [0; 8],
                address: 0,
                sta_s: NONE,
                eta_s: NONE,
                sta_heard_ns: 0,
                eta_heard_ns: 0,
                heard_ns: 0,
                frozen: Frozen::NotStated,
            };
            table.held.insert(index, blank);
            index
        }
    };
    let Some(held) = table.held.get_mut(index) else {
        return;
    };
    if source_ns < held.heard_ns {
        table.counts.out_of_order = table.counts.out_of_order.saturating_add(1);
        return;
    }
    held.heard_ns = source_ns;
    held.callsign = flight.callsign;
    held.address = flight.address;
    if row.scheduling_fix != [0; 8] {
        // Times at the old point are not times at the new one.
        if held.scheduling_fix != [0; 8] && held.scheduling_fix != row.scheduling_fix {
            (held.sta_s, held.eta_s) = (NONE, NONE);
            held.frozen = Frozen::NotStated;
        }
        held.scheduling_fix = row.scheduling_fix;
    }
    take_time(
        row.sta_s,
        &mut held.sta_s,
        &mut held.sta_heard_ns,
        source_ns,
    );
    take_time(
        row.eta_s,
        &mut held.eta_s,
        &mut held.eta_heard_ns,
        source_ns,
    );
    if row.sta_s == TIME_CLEARED {
        held.frozen = Frozen::NotStated;
    }
    if row.frozen != Frozen::NotStated {
        held.frozen = row.frozen;
        held.sta_heard_ns = source_ns;
    }
    table.counts.applied = table.counts.applied.saturating_add(1);
}

fn hear(heard: &mut Vec<([u8; 4], i64)>, centre: [u8; 4], source_ns: i64) {
    if let Some((_, newest)) = heard.iter_mut().find(|(name, _)| *name == centre) {
        *newest = (*newest).max(source_ns);
    } else if heard.len() < CENTRES_MAX {
        heard.push((centre, source_ns));
    }
}

fn apply(table: &mut MeterTable, row: &Meter, source_ns: i64, room: usize) {
    hear(&mut table.heard, row.source, source_ns);
    let flight = match resolve(table, row) {
        Ok(flight) => *flight,
        Err(miss) => {
            let counts = &mut table.counts;
            let count = match miss {
                Miss::None => &mut counts.unmatched,
                Miss::Two => &mut counts.ambiguous,
                Miss::Contradicted => &mut counts.contradicted,
            };
            *count = count.saturating_add(1);
            return;
        }
    };
    let whole = row.change == MeterChange::DeleteFlight;
    if !whole && row.fix == [0; 8] {
        table.counts.no_fix = table.counts.no_fix.saturating_add(1);
        return;
    }
    if row.change == MeterChange::Set {
        set(table, flight, row, source_ns, room);
        return;
    }
    table
        .held
        .retain(|h| h.key != flight.key || h.source != row.source || !(whole || h.fix == row.fix));
    table.counts.applied = table.counts.applied.saturating_add(1);
}

/// Reserves the room of a table of `room` flights and fixes, once.
fn reserve(table: &mut MeterTable, room: usize) {
    if table.names.capacity() >= room {
        return;
    }
    table
        .held
        .reserve_exact(room.saturating_sub(table.held.len()));
    table
        .listed
        .reserve_exact(room.saturating_sub(table.listed.len()));
    table.names.reserve_exact(room);
    table.by_plan.reserve_exact(room);
    table.by_callsign.reserve_exact(room);
    table
        .heard
        .reserve_exact(CENTRES_MAX.saturating_sub(table.heard.len()));
}

/// Sorts the flights of the cutoff for the search and lets go what is held of flights that are not
/// among them.
fn index_names(table: &mut MeterTable) {
    let MeterTable {
        held,
        names,
        by_plan,
        by_callsign,
        ..
    } = table;
    names.sort_unstable_by_key(|f| key_order(&f.key));
    held.retain(|h| {
        names
            .binary_search_by_key(&key_order(&h.key), |f| key_order(&f.key))
            .is_ok()
    });
    let count = u32::try_from(names.len()).unwrap_or(u32::MAX);
    by_plan.clear();
    by_plan.extend(0..count);
    by_plan.sort_unstable_by_key(|i| (names.get(*i as usize).map(|f| f.plan_id), *i));
    by_callsign.clear();
    by_callsign.extend(0..count);
    by_callsign.sort_unstable_by_key(|i| (names.get(*i as usize).map(|f| f.callsign), *i));
}

fn list(table: &mut MeterTable) {
    let MeterTable { held, listed, .. } = table;
    listed.clear();
    listed.extend(
        (0u32..)
            .zip(held.iter())
            .filter(|(_, h)| h.sta_s != NONE)
            .map(|(i, _)| i),
    );
    listed.sort_unstable_by_key(|i| (held.get(*i as usize).map(|h| (h.fix, h.sta_s)), *i));
}

/// Applies the cutoff's meter rows, in their order, to the flights as they stand after the rest
/// of the cutoff, and lets go the times of flights that are over. `room` is the most flights the
/// session holds, and the most flights and fixes held.
pub(crate) fn meter_cutoff(
    table: &mut MeterTable,
    flights: &FlightDriver,
    centre: [u8; 4],
    room: usize,
    batch: &ReceiptBatch,
) {
    let rows = || {
        batch
            .events
            .iter()
            .filter_map(|event: &NormalizedEvent| match event.kind {
                EventKind::Meter(row) => Some((row, event.source_ns)),
                _ => None,
            })
    };
    if rows().next().is_none() {
        let before = table.held.len();
        table
            .held
            .retain(|h| flight_is_named(flights, centre, &h.key));
        if table.held.len() != before {
            list(table);
        }
        return;
    }
    reserve(table, room);
    named_flights_into(flights, centre, &mut table.names);
    index_names(table);
    for (row, source_ns) in rows() {
        apply(table, &row, source_ns, room);
    }
    list(table);
}

/// What is held, and the counts.
pub fn held(table: &MeterTable) -> (&[Held], Counts) {
    (&table.held, table.counts)
}

/// The session's table, for a measurement of it.
pub fn of_session(runtime: &crate::runtime::RegionalRuntime) -> &[Held] {
    &runtime.meter.held
}

/// What a row would name among the flights of the last cutoff with meter rows, for a measurement.
pub fn named_by(
    runtime: &crate::runtime::RegionalRuntime,
    row: &Meter,
) -> Result<(), &'static str> {
    resolve(&runtime.meter, row)
        .map(|_| ())
        .map_err(|miss| match miss {
            Miss::None => "flight not held",
            Miss::Two => "two by that callsign",
            Miss::Contradicted => "contradicted",
        })
}

fn silent(table: &MeterTable, centre: [u8; 4], now_ns: i64) -> bool {
    let newest = table.heard.iter().find(|(name, _)| *name == centre);
    newest.is_none_or(|(_, heard_ns)| {
        now_ns.saturating_sub(*heard_ns) > SILENT_AFTER_S.saturating_mul(SECOND_NS)
    })
}

fn age_s(heard_ns: i64, now_ns: i64) -> i32 {
    i32::try_from(now_ns.saturating_sub(heard_ns) / SECOND_NS).unwrap_or(i32::MAX)
}

fn record(held: &Held, now_ns: i64, stale: bool) -> dif::Overlay {
    let has_eta = held.eta_s != NONE;
    let point = if held.scheduling_fix == [0; 8] {
        dif::METER_POINT_NOT_HEARD
    } else if held.scheduling_fix == held.fix {
        dif::METER_POINT_IS_METER_FIX
    } else {
        dif::METER_POINT_IS_NOT_METER_FIX
    };
    let frozen = match held.frozen {
        Frozen::NotStated => dif::METER_FROZEN_NOT_STATED,
        Frozen::No => dif::METER_NOT_FROZEN,
        Frozen::Yes => dif::METER_FROZEN,
    };
    let name = held.scheduling_fix;
    let len = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    let name = std::str::from_utf8(name.get(..len).unwrap_or_default()).unwrap_or_default();
    dif::Overlay {
        kind: dif::OVERLAY_METER_TIME,
        state: frozen | point | if stale { dif::METER_STALE } else { 0 },
        a: i32::try_from(held.sta_s).unwrap_or(i32::MAX),
        b: if has_eta {
            i32::try_from(held.sta_s.saturating_sub(held.eta_s)).unwrap_or(i32::MAX)
        } else {
            dif::METER_NO_ESTIMATE
        },
        c: age_s(held.sta_heard_ns, now_ns),
        d: if has_eta {
            age_s(held.eta_heard_ns, now_ns)
        } else {
            -1
        },
        e: held.address,
        id: held.callsign,
        other: held.fix,
        text: dif::Text::from_str_clipped(name).0,
        ..dif::Overlay::default()
    }
}

/// The frame's records: the counts, then each listed flight and fix. Nothing until a row was heard.
pub(crate) fn overlays(table: &MeterTable, now_ns: i64, out: &mut Vec<dif::Overlay>) {
    let counts = table.counts;
    let Some(newest) = table.heard.iter().map(|(_, heard_ns)| *heard_ns).max() else {
        return;
    };
    let count = |n: u64| i32::try_from(n).unwrap_or(i32::MAX);
    out.push(dif::Overlay {
        kind: dif::OVERLAY_METER_STATE,
        a: count(table.listed.len() as u64),
        b: count(table.listed.len().saturating_sub(LISTED_MAX) as u64),
        c: count(counts.unmatched),
        d: count(counts.ambiguous),
        e: u32::try_from(counts.contradicted).unwrap_or(u32::MAX),
        id: i64::from(age_s(newest, now_ns)).to_le_bytes(),
        ..dif::Overlay::default()
    });
    let listed = table.listed.iter().take(LISTED_MAX);
    out.extend(
        listed
            .filter_map(|i| table.held.get(*i as usize))
            .map(|held| record(held, now_ns, silent(table, held.source, now_ns))),
    );
}

fn held_encode(held: &Held, enc: &mut Enc) {
    let Held {
        key,
        fix,
        source,
        scheduling_fix,
        callsign,
        address,
        sta_s,
        eta_s,
        sta_heard_ns,
        eta_heard_ns,
        heard_ns,
        frozen,
    } = held;
    flight_key_encode(key, enc);
    enc.raw(fix);
    enc.raw(source);
    enc.raw(scheduling_fix);
    enc.raw(callsign);
    enc.u32(*address);
    for time in [sta_s, eta_s, sta_heard_ns, eta_heard_ns, heard_ns] {
        enc.i64(*time);
    }
    enc.u8(*frozen as u8);
}

fn held_decode(dec: &mut Dec<'_>) -> Result<Held, CodecError> {
    Ok(Held {
        key: flight_key_decode(dec)?,
        fix: dec.arr()?,
        source: dec.arr()?,
        scheduling_fix: dec.arr()?,
        callsign: dec.arr()?,
        address: dec.u32()?,
        sta_s: dec.i64()?,
        eta_s: dec.i64()?,
        sta_heard_ns: dec.i64()?,
        eta_heard_ns: dec.i64()?,
        heard_ns: dec.i64()?,
        frozen: match dec.u8()? {
            0 => Frozen::NotStated,
            1 => Frozen::No,
            2 => Frozen::Yes,
            other => return Err(CodecError::UnknownTag("frozen", other)),
        },
    })
}

/// The table as bytes (OA-REG-152).
pub(crate) fn meter_encode(table: &MeterTable, enc: &mut Enc) {
    let mut counts = table.counts;
    for count in counts.each() {
        enc.u64(*count);
    }
    enc.usize(table.heard.len());
    for (centre, heard_ns) in &table.heard {
        enc.raw(centre);
        enc.i64(*heard_ns);
    }
    enc.usize(table.held.len());
    for held in &table.held {
        held_encode(held, enc);
    }
}

/// Reads what [`meter_encode`] wrote, for a session of `room` flights.
pub(crate) fn meter_decode(
    table: &mut MeterTable,
    room: usize,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    for count in table.counts.each() {
        *count = dec.u64()?;
    }
    let centres = dec.usize()?;
    refuse_unless(centres <= CENTRES_MAX, "meter")?;
    table.heard.clear();
    table.heard.reserve_exact(centres);
    for _ in 0..centres {
        table.heard.push((dec.arr()?, dec.i64()?));
    }
    let len = dec.usize()?;
    refuse_unless(len <= room, "meter")?;
    table.held.clear();
    table.listed.clear();
    if table.heard.is_empty() {
        return Ok(());
    }
    reserve(table, room);
    for _ in 0..len {
        let held = held_decode(dec)?;
        let after = table.held.last().is_none_or(|last| {
            place(&last.key, last.fix, last.source) < place(&held.key, held.fix, held.source)
        });
        refuse_unless(after, "meter")?;
        table.held.push(held);
    }
    list(table);
    Ok(())
}

#[cfg(test)]
#[path = "meter_tests.rs"]
mod tests;
