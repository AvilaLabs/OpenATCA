//! The bridge as bytes, for a session's saved state (OA-REG-155): all it holds but what the last
//! input made. The links are written as they are, though an engine that takes over makes them new:
//! a standby goes on following the log first, and the next frame there is judged by them.

use super::check::Check;
use super::logged::{decode_facility, encode_facility};
use super::notices::{ControllerNotice, Telling, MAX_NOTICES};
use super::{Bound, Facility, IfcCounters, Interfacility, Neighbour, Neighbours, Open, Owed};
use super::{Phase, Seen, MAX_BOUND, MAX_NEIGHBOURS, MAX_OPEN};
use crate::state_column::text_decode;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};
use oa_flight::{flight_key_decode, flight_key_encode, FlightKey, PoSubject};
use oa_ifc::{FlightId, HandoffId, WIRE_MAX};

/// The most checks of one neighbour: one of each flight bound, as many ended and not over, and as
/// many that the neighbour states and we have not bound.
const MAX_CHECKS: usize = 3 * MAX_BOUND;
/// The most doubts marked: one for each check there can be.
const MAX_MARKED: usize = MAX_NEIGHBOURS * MAX_CHECKS;
/// The most frames that wait to be taken: an input's own are taken at once, so these are those of
/// the entries since the last one.
const MAX_OUTBOUND: usize = 4096;
/// The longest notice, in bytes.
const MAX_TEXT: usize = 256;

type Refused = Result<(), &'static str>;

/// Appends whether the session has a bridge, and it. `Err` names what is over its bound.
pub(crate) fn neighbours_encode(held: Option<&Neighbours>, enc: &mut Enc) -> Refused {
    enc.bool(held.is_some());
    let Some(Neighbours {
        bridge,
        // What the last input made: `logged::apply` replaces both before anything reads them.
        sent: _,
        notices: _,
    }) = held
    else {
        return Ok(());
    };
    bridge_encode(bridge, enc)
}

/// Reads what [`neighbours_encode`] wrote.
pub(crate) fn neighbours_decode(dec: &mut Dec<'_>) -> Result<Option<Box<Neighbours>>, CodecError> {
    if !dec.bool()? {
        return Ok(None);
    }
    Ok(Some(Box::new(Neighbours {
        bridge: bridge_decode(dec)?,
        sent: Vec::new(),
        notices: Vec::new(),
    })))
}

fn bridge_encode(bridge: &Interfacility, enc: &mut Enc) -> Refused {
    // Taken apart with no `..`, here and below, so that a new field is judged.
    let Interfacility {
        local,
        own,
        neighbours,
        bound,
        notices,
        lost_told,
        outbound,
        first_sequence,
        sequence,
        session,
        offered,
        marked,
        now_ns,
        given_ms,
        held_back_ms,
        ticked_ms,
        served_ms,
        counters,
    } = bridge;
    // `local` is the name of `own`.
    let _ = local;
    facility_put(enc, own)?;
    enc.u64(*first_sequence);
    enc.u32(*session);
    list_put(enc, neighbours, MAX_NEIGHBOURS, "neighbours", neighbour_put)?;
    list_put(enc, bound, MAX_BOUND, "neighbours.bound", bound_put)?;
    list_put(enc, notices, MAX_NOTICES, "neighbours.notices", notice_put)?;
    enc.u64(*lost_told);
    list_put(
        enc,
        outbound,
        MAX_OUTBOUND,
        "neighbours.outbound",
        frame_put,
    )?;
    enc.u64(*sequence);
    enc.u32(*offered);
    list_put(enc, marked, MAX_MARKED, "neighbours.marked", |enc, key| {
        flight_key_encode(key, enc);
        Ok(())
    })?;
    for time in [now_ns, given_ms, held_back_ms, ticked_ms, served_ms] {
        enc.i64(*time);
    }
    let IfcCounters {
        notices_dropped,
        unbound,
        refused_by_table,
        applied,
        plans_refused,
        not_holder,
    } = *counters;
    for count in [
        notices_dropped,
        unbound,
        refused_by_table,
        applied,
        plans_refused,
        not_holder,
    ] {
        enc.u64(count);
    }
    Ok(())
}

fn bridge_decode(dec: &mut Dec<'_>) -> Result<Interfacility, CodecError> {
    let own = decode_facility(dec)?;
    let (first_sequence, session) = (dec.u64()?, dec.u32()?);
    let mut bridge = Interfacility::new(own, first_sequence, session);
    for _ in 0..dec.len(MAX_NEIGHBOURS, "neighbours")? {
        neighbour_take(dec, &mut bridge)?;
    }
    bridge.bound = list_take(dec, MAX_BOUND, "neighbours.bound", bound_take)?;
    one_a_flight(&bridge.bound, |b| b.key, "neighbours.bound")?;
    bridge.notices = list_take(dec, MAX_NOTICES, "neighbours.notices", notice_take)?;
    bridge.lost_told = dec.u64()?;
    let neighbours = bridge.neighbours.len();
    bridge.outbound = list_take(dec, MAX_OUTBOUND, "neighbours.outbound", |dec| {
        let to = usize::from(dec.u8()?);
        refuse_unless(to < neighbours, "neighbours.outbound")?;
        let len = usize::from(dec.u8()?);
        refuse_unless(len <= WIRE_MAX, "neighbours.outbound")?;
        Ok((to, dec.rest(len)?.to_vec()))
    })?;
    bridge.sequence = dec.u64()?;
    bridge.offered = dec.u32()?;
    bridge.marked = list_take(dec, MAX_MARKED, "neighbours.marked", flight_key_decode)?;
    one_a_flight(&bridge.marked, |key| *key, "neighbours.marked")?;
    bridge.now_ns = dec.i64()?;
    bridge.given_ms = dec.i64()?;
    bridge.held_back_ms = dec.i64()?;
    bridge.ticked_ms = dec.i64()?;
    bridge.served_ms = dec.i64()?;
    bridge.counters = IfcCounters {
        notices_dropped: dec.u64()?,
        unbound: dec.u64()?,
        refused_by_table: dec.u64()?,
        applied: dec.u64()?,
        plans_refused: dec.u64()?,
        not_holder: dec.u64()?,
    };
    Ok(bridge)
}

fn neighbour_put(enc: &mut Enc, neighbour: &Neighbour) -> Refused {
    let Neighbour {
        name,
        facility,
        link,
        open,
        owed,
        seen,
        checks,
        up_ms,
        withdrawn,
        stated,
        dropped,
    } = neighbour;
    // `name` is that of `facility`.
    let _ = name;
    facility_put(enc, facility)?;
    link.state_encode(enc)?;
    list_put(enc, open, MAX_OPEN, "neighbours.open", open_put)?;
    list_put(enc, owed, MAX_BOUND, "neighbours.owed", owed_put)?;
    list_put(enc, seen, MAX_BOUND, "neighbours.seen", |enc, seen| {
        let Seen { flight, hid } = seen;
        flight_key_encode(flight, enc);
        handoff_put(enc, *hid);
        Ok(())
    })?;
    list_put(
        enc,
        checks,
        MAX_CHECKS,
        "neighbours.checks",
        |enc, check| {
            check.state_encode(enc);
            Ok(())
        },
    )?;
    enc.i64(*up_ms);
    let name = "neighbours.withdrawn";
    list_put(enc, withdrawn, MAX_OPEN, name, |enc, (number, at_ms)| {
        enc.u16(*number);
        enc.i64(*at_ms);
        Ok(())
    })?;
    enc.u32(*stated);
    enc.bool(*dropped);
    Ok(())
}

/// Reads one neighbour into `bridge`: added as the session added it, which refuses a name that
/// stands already for a facility, and then given what it held.
fn neighbour_take(dec: &mut Dec<'_>, bridge: &mut Interfacility) -> Result<(), CodecError> {
    let facility = decode_facility(dec)?;
    let at = bridge
        .add_neighbour(facility)
        .map_err(|_| CodecError::BadValue("neighbours.name"))?;
    let Some(n) = bridge.neighbours.get_mut(at) else {
        return Err(CodecError::BadValue("neighbours"));
    };
    n.link.state_decode(dec)?;
    n.open = list_take(dec, MAX_OPEN, "neighbours.open", open_take)?;
    n.owed = list_take(dec, MAX_BOUND, "neighbours.owed", owed_take)?;
    one_a_flight(&n.owed, |o| (o.hid, o.failed), "neighbours.owed")?;
    n.seen = list_take(dec, MAX_BOUND, "neighbours.seen", |dec| {
        Ok(Seen {
            flight: flight_key_decode(dec)?,
            hid: handoff_take(dec)?,
        })
    })?;
    one_a_flight(&n.seen, |s| s.flight, "neighbours.seen")?;
    n.checks = list_take(dec, MAX_CHECKS, "neighbours.checks", Check::state_decode)?;
    let bound: Vec<FlightKey> = n.checks.iter().filter_map(Check::bound_flight).collect();
    one_a_flight(&bound, |key| *key, "neighbours.checks")?;
    n.up_ms = dec.i64()?;
    n.withdrawn = list_take(dec, MAX_OPEN, "neighbours.withdrawn", |dec| {
        Ok((dec.u16()?, dec.i64()?))
    })?;
    n.stated = dec.u32()?;
    n.dropped = dec.bool()?;
    Ok(())
}

/// Refuses as `field` two rows for what the bridge keeps one of.
fn one_a_flight<T, K: PartialEq>(
    rows: &[T],
    of: impl Fn(&T) -> K,
    field: &'static str,
) -> Result<(), CodecError> {
    let twice = (rows.iter().enumerate())
        .any(|(at, row)| rows.iter().skip(at + 1).any(|other| of(other) == of(row)));
    refuse_unless(!twice, field)
}

fn list_put<T>(
    enc: &mut Enc,
    rows: &[T],
    max: usize,
    name: &'static str,
    put: impl Fn(&mut Enc, &T) -> Refused,
) -> Refused {
    if rows.len() > max {
        return Err(name);
    }
    enc.usize(rows.len());
    rows.iter().try_for_each(|row| put(enc, row))
}

fn list_take<T>(
    dec: &mut Dec<'_>,
    max: usize,
    name: &'static str,
    mut take: impl FnMut(&mut Dec<'_>) -> Result<T, CodecError>,
) -> Result<Vec<T>, CodecError> {
    (0..dec.len(max, name)?).map(|_| take(dec)).collect()
}

fn facility_put(enc: &mut Enc, facility: &Facility) -> Refused {
    encode_facility(enc, facility).map_err(|_| "neighbours.feed_codes")
}

fn frame_put(enc: &mut Enc, (to, frame): &(usize, Vec<u8>)) -> Refused {
    let bad = |_| "neighbours.outbound";
    enc.u8(u8::try_from(*to).map_err(bad)?);
    enc.u8(u8::try_from(frame.len()).map_err(bad)?);
    enc.raw(frame);
    Ok(())
}

pub(super) fn flight_id_put(enc: &mut Enc, id: &FlightId) {
    let FlightId {
        acid,
        code,
        departure,
        destination,
    } = id;
    enc.raw(acid);
    enc.u16(*code);
    enc.raw(departure);
    enc.raw(destination);
}

pub(super) fn flight_id_take(dec: &mut Dec<'_>) -> Result<FlightId, CodecError> {
    Ok(FlightId {
        acid: dec.arr()?,
        code: dec.u16()?,
        departure: dec.arr()?,
        destination: dec.arr()?,
    })
}

pub(super) fn handoff_put(enc: &mut Enc, id: HandoffId) {
    let HandoffId {
        unit,
        session,
        counter,
    } = id;
    enc.raw(&unit);
    enc.u32(session);
    enc.u32(counter);
}

pub(super) fn handoff_take(dec: &mut Dec<'_>) -> Result<HandoffId, CodecError> {
    Ok(HandoffId {
        unit: dec.arr()?,
        session: dec.u32()?,
        counter: dec.u32()?,
    })
}

fn bound_put(enc: &mut Enc, bound: &Bound) -> Refused {
    let Bound {
        key,
        subject,
        id,
        looked,
    } = bound;
    let PoSubject {
        gufi,
        address,
        centre,
        plan_id,
    } = subject;
    flight_key_encode(key, enc);
    enc.u128(*gufi);
    enc.u32(*address);
    enc.raw(centre);
    enc.raw(plan_id);
    flight_id_put(enc, id);
    enc.usize(*looked);
    Ok(())
}

fn bound_take(dec: &mut Dec<'_>) -> Result<Bound, CodecError> {
    Ok(Bound {
        key: flight_key_decode(dec)?,
        subject: PoSubject {
            gufi: dec.u128()?,
            address: dec.u32()?,
            centre: dec.arr()?,
            plan_id: dec.arr()?,
        },
        id: flight_id_take(dec)?,
        looked: dec.usize()?,
    })
}

fn open_put(enc: &mut Enc, open: &Open) -> Refused {
    let Open {
        key,
        id,
        hid,
        ours,
        number,
        asked,
        sector,
        phase,
    } = open;
    flight_key_encode(key, enc);
    flight_id_put(enc, id);
    enc.bool(hid.is_some());
    if let Some(hid) = hid {
        handoff_put(enc, *hid);
    }
    enc.bool(*ours);
    enc.u16(*number);
    enc.bool(asked.is_some());
    enc.u16(asked.unwrap_or(0));
    enc.raw(sector);
    enc.u8(match phase {
        Phase::Offered => 0,
        Phase::Retracting => 1,
        Phase::Accepting => 2,
        Phase::Applied => 3,
    });
    Ok(())
}

fn open_take(dec: &mut Dec<'_>) -> Result<Open, CodecError> {
    let key = flight_key_decode(dec)?;
    let id = flight_id_take(dec)?;
    let hid = if dec.bool()? {
        Some(handoff_take(dec)?)
    } else {
        None
    };
    let (ours, number) = (dec.bool()?, dec.u16()?);
    let (some, asked) = (dec.bool()?, dec.u16()?);
    let sector = dec.arr()?;
    let phase = match dec.u8()? {
        0 => Phase::Offered,
        1 => Phase::Retracting,
        2 => Phase::Accepting,
        3 => Phase::Applied,
        tag => return Err(CodecError::UnknownTag("neighbours.phase", tag)),
    };
    Ok(Open {
        key,
        id,
        hid,
        ours,
        number,
        asked: some.then_some(asked),
        sector,
        phase,
    })
}

fn owed_put(enc: &mut Enc, owed: &Owed) -> Refused {
    let Owed {
        failed,
        flight,
        hid,
        number,
        after_ms,
    } = owed;
    enc.bool(*failed);
    flight_id_put(enc, flight);
    handoff_put(enc, *hid);
    enc.bool(number.is_some());
    enc.u16(number.unwrap_or(0));
    enc.i64(*after_ms);
    Ok(())
}

fn owed_take(dec: &mut Dec<'_>) -> Result<Owed, CodecError> {
    let (failed, flight, hid) = (dec.bool()?, flight_id_take(dec)?, handoff_take(dec)?);
    let (some, number) = (dec.bool()?, dec.u16()?);
    Ok(Owed {
        failed,
        flight,
        hid,
        number: some.then_some(number),
        after_ms: dec.i64()?,
    })
}

fn notice_put(enc: &mut Enc, notice: &ControllerNotice) -> Refused {
    let ControllerNotice {
        at_ns,
        peer,
        text,
        telling,
    } = notice;
    if text.len() > MAX_TEXT {
        return Err("neighbours.text");
    }
    enc.i64(*at_ns);
    enc.raw(peer);
    enc.usize(text.len());
    enc.raw(text.as_bytes());
    enc.bool(telling.is_some());
    if let Some(Telling {
        key,
        named,
        told_ms,
    }) = telling
    {
        enc.bool(key.is_some());
        if let Some(key) = key {
            flight_key_encode(key, enc);
        }
        enc.u128(named.0);
        flight_id_put(enc, &named.1);
        enc.i64(*told_ms);
    }
    Ok(())
}

fn notice_take(dec: &mut Dec<'_>) -> Result<ControllerNotice, CodecError> {
    let (at_ns, peer) = (dec.i64()?, dec.arr()?);
    let text = text_decode(dec, MAX_TEXT, "neighbours.text")?;
    let telling = if dec.bool()? {
        let key = if dec.bool()? {
            Some(flight_key_decode(dec)?)
        } else {
            None
        };
        Some(Telling {
            key,
            named: (dec.u128()?, flight_id_take(dec)?),
            told_ms: dec.i64()?,
        })
    } else {
        None
    };
    Ok(ControllerNotice {
        at_ns,
        peer,
        text,
        telling,
    })
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

/// For a test of a whole session's state: our handoffs offered, the neighbour's we accepted and
/// wait on, the point-outs, the doubts marked and the checks.
#[cfg(test)]
pub(crate) fn test_holds(held: &Neighbours) -> [usize; 5] {
    let open = |is: fn(&Open) -> bool| {
        let all = held.bridge.neighbours.iter().flat_map(|n| &n.open);
        all.filter(|o| is(o)).count()
    };
    [
        open(|o| o.hid.is_some() && o.ours && o.phase == Phase::Offered),
        open(|o| !o.ours && o.phase == Phase::Accepting),
        open(|o| o.hid.is_none()),
        held.bridge.marked.len(),
        held.bridge.neighbours.iter().map(|n| n.checks.len()).sum(),
    ]
}
