//! The table of marked emergencies as bytes (OA-REG-153): every mark with what was stated of it
//! and what its line has to say, the last number given, and the voice passes due.

use super::*;
use oa_field_codec::{CodecError, Dec, Enc};

/// Appends the table.
pub(crate) fn emergency_table_encode(table: &EmergencyTable, enc: &mut Enc) {
    let EmergencyTable {
        rows,
        last_id,
        passes,
        unheld,
        speakers: _,
        told_once: _,
    } = table;
    enc.usize(rows.len());
    for row in rows {
        mark_encode(row, enc);
    }
    enc.u32(*last_id);
    enc.usize(passes.len());
    for pass in passes {
        pass_encode(pass, enc);
    }
    opt_encode(enc, unheld.as_ref(), |e, pass| pass_encode(pass, e));
}

/// Reads the table [`emergency_table_encode`] wrote.
pub(crate) fn emergency_table_decode(dec: &mut Dec<'_>) -> Result<EmergencyTable, CodecError> {
    let mut table = EmergencyTable::default();
    for _ in 0..dec.len(MAX_EMERGENCIES, "emergencies.rows")? {
        table.rows.push(mark_decode(dec)?);
    }
    table.last_id = dec.u32()?;
    for _ in 0..dec.len(MAX_PASSES, "emergencies.passes")? {
        table.passes.push(pass_decode(dec)?);
    }
    table.unheld = opt_decode(dec, pass_decode)?;
    Ok(table)
}

/// Whether there is a value, then the value.
fn opt_encode<T>(enc: &mut Enc, value: Option<&T>, one: impl FnOnce(&mut Enc, &T)) {
    enc.bool(value.is_some());
    if let Some(value) = value {
        one(enc, value);
    }
}

fn opt_decode<'a, T>(
    dec: &mut Dec<'a>,
    one: impl FnOnce(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<Option<T>, CodecError> {
    dec.bool()?.then(|| one(dec)).transpose()
}

fn opt_u32(enc: &mut Enc, value: Option<u32>) {
    opt_encode(enc, value.as_ref(), |e, v| e.u32(*v));
}

fn opt_i64(enc: &mut Enc, value: Option<i64>) {
    opt_encode(enc, value.as_ref(), |e, v| e.i64(*v));
}

fn opt_name(enc: &mut Enc, value: Option<[u8; 8]>) {
    opt_encode(enc, value.as_ref(), |e, v| e.raw(v));
}

/// A detail with its time and position.
fn stated_encode<T>(enc: &mut Enc, stated: Option<&Stated<T>>, one: impl FnOnce(&mut Enc, &T)) {
    opt_encode(enc, stated, |e, stated| {
        let Stated { value, at_ns, by } = stated;
        one(e, value);
        e.i64(*at_ns);
        e.raw(by);
    });
}

fn stated_decode<'a, T>(
    dec: &mut Dec<'a>,
    one: impl FnOnce(&mut Dec<'a>) -> Result<T, CodecError>,
) -> Result<Option<Stated<T>>, CodecError> {
    opt_decode(dec, |dec| {
        Ok(Stated {
            value: one(dec)?,
            at_ns: dec.i64()?,
            by: dec.arr()?,
        })
    })
}

fn text_encode(enc: &mut Enc, text: &DetailText) {
    let DetailText { bytes: _, len: _ } = text;
    enc.usize(text.as_bytes().len());
    enc.raw(text.as_bytes());
}

fn text_decode(dec: &mut Dec<'_>) -> Result<DetailText, CodecError> {
    let len = dec.len(DETAIL_TEXT_MAX, "emergencies.text")?;
    DetailText::new(dec.rest(len)?).ok_or(CodecError::BadValue("emergencies.text"))
}

fn type_decode(dec: &mut Dec<'_>) -> Result<TypeName, CodecError> {
    Ok(TypeName(dec.arr()?))
}

fn position_encode(position: &Position, enc: &mut Enc) {
    let Position {
        lat_e7,
        lon_e7,
        alt_ft,
        r95_mm,
        at_ns,
    } = position;
    enc.i32(*lat_e7);
    enc.i32(*lon_e7);
    enc.i32(*alt_ft);
    enc.u32(*r95_mm);
    enc.i64(*at_ns);
}

fn position_decode(dec: &mut Dec<'_>) -> Result<Position, CodecError> {
    Ok(Position {
        lat_e7: dec.i32()?,
        lon_e7: dec.i32()?,
        alt_ft: dec.i32()?,
        r95_mm: dec.u32()?,
        at_ns: dec.i64()?,
    })
}

fn mark_encode(mark: &MarkedEmergency, enc: &mut Enc) {
    let MarkedEmergency {
        id,
        on,
        key,
        address,
        flight,
        callsign,
        said,
        was,
        marked_ns,
        marked_by,
        position,
        off_ns,
        found_ns,
        first,
        possible,
        may_be,
        waits,
        waits_from_ns,
        shares,
        namesake,
        plans,
        unheard,
        noticed,
        noticed_ns,
        held_by,
        told,
        nature,
        wishes,
        fuel,
        persons,
        aircraft_type,
    } = mark;
    enc.u32(*id);
    opt_u32(enc, *on);
    enc.u32(*key);
    opt_u32(enc, *address);
    opt_encode(enc, flight.as_ref(), |e, v| e.u128(*v));
    enc.raw(callsign);
    enc.raw(said);
    opt_name(enc, *was);
    enc.i64(*marked_ns);
    enc.raw(marked_by);
    position_encode(position, enc);
    opt_i64(enc, *off_ns);
    opt_i64(enc, *found_ns);
    enc.bool(*first);
    enc.u8(*possible);
    opt_u32(enc, *may_be);
    enc.bool(*waits);
    opt_i64(enc, *waits_from_ns);
    opt_u32(enc, *shares);
    opt_u32(enc, *namesake);
    enc.u8(*plans);
    enc.u16(*unheard);
    let (off, label, found) = noticed;
    opt_i64(enc, *off);
    opt_encode(enc, label.as_ref(), |e, (was, now)| {
        e.raw(was);
        e.raw(now);
    });
    opt_i64(enc, *found);
    enc.i64(*noticed_ns);
    opt_name(enc, *held_by);
    opt_encode(enc, told.as_ref(), |e, (flight, to)| {
        e.u128(*flight);
        e.raw(to);
    });
    stated_encode(enc, nature.as_ref(), text_encode);
    stated_encode(enc, wishes.as_ref(), text_encode);
    stated_encode(enc, fuel.as_ref(), |e, v| e.u32(*v));
    stated_encode(enc, persons.as_ref(), |e, v| e.u32(*v));
    stated_encode(enc, aircraft_type.as_ref(), |e, v| e.raw(&v.0));
}

fn mark_decode(dec: &mut Dec<'_>) -> Result<MarkedEmergency, CodecError> {
    Ok(MarkedEmergency {
        id: dec.u32()?,
        on: opt_decode(dec, Dec::u32)?,
        key: dec.u32()?,
        address: opt_decode(dec, Dec::u32)?,
        flight: opt_decode(dec, Dec::u128)?,
        callsign: dec.arr()?,
        said: dec.arr()?,
        was: opt_decode(dec, Dec::arr)?,
        marked_ns: dec.i64()?,
        marked_by: dec.arr()?,
        position: position_decode(dec)?,
        off_ns: opt_decode(dec, Dec::i64)?,
        found_ns: opt_decode(dec, Dec::i64)?,
        first: dec.bool()?,
        possible: dec.u8()?,
        may_be: opt_decode(dec, Dec::u32)?,
        waits: dec.bool()?,
        waits_from_ns: opt_decode(dec, Dec::i64)?,
        shares: opt_decode(dec, Dec::u32)?,
        namesake: opt_decode(dec, Dec::u32)?,
        plans: dec.u8()?,
        unheard: dec.u16()?,
        noticed: (
            opt_decode(dec, Dec::i64)?,
            opt_decode(dec, |d| Ok((d.arr()?, d.arr()?)))?,
            opt_decode(dec, Dec::i64)?,
        ),
        noticed_ns: dec.i64()?,
        held_by: opt_decode(dec, Dec::arr)?,
        told: opt_decode(dec, |d| Ok((d.u128()?, d.arr()?)))?,
        nature: stated_decode(dec, text_decode)?,
        wishes: stated_decode(dec, text_decode)?,
        fuel: stated_decode(dec, Dec::u32)?,
        persons: stated_decode(dec, Dec::u32)?,
        aircraft_type: stated_decode(dec, type_decode)?,
    })
}

fn pass_encode(pass: &VoicePass, enc: &mut Enc) {
    let VoicePass {
        mark,
        flight,
        callsign,
        to,
        sender,
    } = pass;
    enc.u32(*mark);
    enc.u128(*flight);
    enc.raw(callsign);
    enc.raw(to);
    enc.raw(sender);
}

fn pass_decode(dec: &mut Dec<'_>) -> Result<VoicePass, CodecError> {
    Ok(VoicePass {
        mark: dec.u32()?,
        flight: dec.u128()?,
        callsign: dec.arr()?,
        to: dec.arr()?,
        sender: dec.arr()?,
    })
}
