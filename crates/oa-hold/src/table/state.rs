//! The table of holds as bytes (OA-REG-152). The reader is given a table with the limits the run
//! gave and refuses one written under others. Every type is taken apart with no `..`.

use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

use super::{HoldTable, BLANK};
use crate::{Config, Counts, Efc, Hold, HoldRecord, Leg, Turn, MAX_HOLDS};

fn record_encode(record: &HoldRecord, enc: &mut Enc) {
    let HoldRecord {
        flight,
        fix,
        course_deg,
        turn,
        leg,
        altitude_ft,
        efc,
        entered_by,
        entered_ns,
        changed_by,
        changed_ns,
    } = record;
    enc.u64(*flight);
    enc.raw(fix);
    enc.u16(*course_deg);
    enc.bool(matches!(turn, Turn::Left));
    let (distance, length) = match leg {
        Leg::TimeS(seconds) => (false, *seconds),
        Leg::DistanceTenthNm(tenths) => (true, *tenths),
    };
    enc.bool(distance);
    enc.u16(length);
    enc.opt_i32(*altitude_ft);
    let (stated, at) = match efc {
        Efc::At(at) => (true, *at),
        Efc::NotStated => (false, 0),
    };
    enc.bool(stated);
    enc.i64(at);
    enc.u64(*entered_by);
    enc.i64(*entered_ns);
    enc.u64(*changed_by);
    enc.i64(*changed_ns);
}

fn record_decode(dec: &mut Dec<'_>) -> Result<HoldRecord, CodecError> {
    let flight = dec.u64()?;
    let fix = dec.arr()?;
    let course_deg = dec.u16()?;
    let turn = if dec.bool()? { Turn::Left } else { Turn::Right };
    let distance = dec.bool()?;
    let length = dec.u16()?;
    let leg = if distance {
        Leg::DistanceTenthNm(length)
    } else {
        Leg::TimeS(length)
    };
    let altitude_ft = dec.opt_i32()?;
    let stated = dec.bool()?;
    let at = dec.i64()?;
    Ok(HoldRecord {
        flight,
        fix,
        course_deg,
        turn,
        leg,
        altitude_ft,
        efc: if stated { Efc::At(at) } else { Efc::NotStated },
        entered_by: dec.u64()?,
        entered_ns: dec.i64()?,
        changed_by: dec.u64()?,
        changed_ns: dec.i64()?,
    })
}

/// Appends the limits, the holds, the version counter and the counts.
pub fn hold_table_encode(table: &HoldTable, enc: &mut Enc) {
    let HoldTable {
        config,
        holds,
        len,
        last_version,
        counts,
    } = table;
    let Config {
        efc_warn_ns,
        max_efc_ahead_ns,
    } = config;
    enc.i64(*efc_warn_ns);
    enc.i64(*max_efc_ahead_ns);
    enc.usize(*len);
    for Hold { record, version } in holds.iter().take(*len) {
        record_encode(record, enc);
        enc.u64(*version);
    }
    enc.u64(*last_version);
    let Counts { accepted, refused } = counts;
    enc.u64(*accepted);
    for count in refused {
        enc.u64(*count);
    }
}

/// Reads into `table` what [`hold_table_encode`] wrote. After a refusal the table is not to be
/// used.
pub fn hold_table_decode(table: &mut HoldTable, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let config = Config {
        efc_warn_ns: dec.i64()?,
        max_efc_ahead_ns: dec.i64()?,
    };
    refuse_unless(config == table.config, "holds.config")?;
    let len = dec.usize()?;
    refuse_unless(len <= MAX_HOLDS, "holds.table")?;
    table.holds = [BLANK; MAX_HOLDS];
    table.len = len;
    let mut last = None;
    for hold in table.holds.iter_mut().take(len) {
        let record = record_decode(dec)?;
        // One hold a flight, ascending: the search reads them in this order.
        refuse_unless(last < Some(record.flight), "holds.table")?;
        last = Some(record.flight);
        *hold = Hold {
            record,
            version: dec.u64()?,
        };
    }
    table.last_version = dec.u64()?;
    let given = table
        .holds
        .iter()
        .take(len)
        .all(|hold| hold.version <= table.last_version);
    refuse_unless(given, "holds.table")?;
    table.counts.accepted = dec.u64()?;
    for count in &mut table.counts.refused {
        *count = dec.u64()?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
