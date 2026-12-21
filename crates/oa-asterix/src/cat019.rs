//! ASTERIX category 019, multilateration system status messages, Ed 1.3 (Part 18). Typed decode
//! and encode of the items a feed-state check needs (I019/010 data source identifier, I019/000
//! message type, I019/140 time of day, I019/550 system status); the other items the UAP carries
//! (551, 552, 553, 600, 610, 620, RE, SP) are kept as raw bytes, skipped by their length.
//! Core (pure).
//!
//! The layouts are those of the public definition of Ed 1.3 (the machine-readable mirror of the
//! UAP and the items: FRN 1 to 10 as items, 11 and 12 not used, 13 RE, 14 SP).

use crate::common::*;
use crate::error::ErrorKind;

/// I019/000 message type: start of update cycle (5.2.1).
pub const START_OF_UPDATE_CYCLE: u8 = 1;
/// I019/000 message type: periodic status message (5.2.1).
pub const PERIODIC_STATUS: u8 = 2;
/// I019/000 message type: event-triggered status message (5.2.1).
pub const EVENT_STATUS: u8 = 3;

/// I019/550 NOGO: the system is operational (5.2.4).
pub const NOGO_OPERATIONAL: u8 = 0;
/// I019/550 NOGO: the system is degraded.
pub const NOGO_DEGRADED: u8 = 1;
/// I019/550 NOGO: the system is not operational (NOGO).
pub const NOGO_NOGO: u8 = 2;
/// I019/550 NOGO: the code 3, undefined by the specification.
pub const NOGO_UNDEFINED: u8 = 3;

/// I019/550 system status (5.2.4): the operational release status and three flags. The three
/// low bits are spare and must be zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct SystemStatus019 {
    /// NOGO, two bits: 0 operational, 1 degraded, 2 NOGO, 3 undefined.
    pub nogo: u8,
    /// OVL: the system is overloaded.
    pub overload: bool,
    /// TSV: the time source is not valid.
    pub time_invalid: bool,
    /// TTF: the test target has failed.
    pub test_target_failure: bool,
}

/// One CAT019 data record. A7.2 and A3: a short-lived decode result, not a hot collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Cat019 {
    /// I019/010 (mandatory).
    pub source: SourceId,
    /// I019/000 message type, the octet as sent (1 start of update cycle, 2 periodic status, 3
    /// event-triggered status, others kept as sent). Mandatory; an encoded record always
    /// carries it.
    pub message_type: u8,
    /// I019/140 time of day, 1/128 s since midnight (24 bits).
    pub time_of_day: Option<u32>,
    /// I019/550.
    pub status: Option<SystemStatus019>,
    /// Items not decoded above (551, 552, 553, 600, 610, 620, RE, SP).
    pub raw: Vec<RawItem>,
}

fn first(b: &[u8]) -> Result<u8, ErrorKind> {
    b.first().copied().ok_or(ErrorKind::Truncated)
}

fn fixed(b: &[u8], n: usize) -> Result<u32, ErrorKind> {
    let mut p = 0;
    let v = rd(b, &mut p, n)?;
    done(b, p)?;
    Ok(v)
}

/// Decodes the item `b` of FRN `frn` into `rec`; `Ok(false)` if the FRN is not typed here.
pub(crate) fn decode_item(rec: &mut Cat019, frn: u8, b: &[u8]) -> Result<bool, ErrorKind> {
    match frn {
        1 => {
            rec.source = SourceId {
                sac: first(b)?,
                sic: *b.get(1).ok_or(ErrorKind::Truncated)?,
            }
        }
        2 => rec.message_type = first(b)?,
        3 => rec.time_of_day = Some(fixed(b, 3)?),
        4 => {
            let p = first(b)?;
            rec.status = Some(SystemStatus019 {
                nogo: p >> 6,
                overload: p >> 5 & 1 == 1,
                time_invalid: p >> 4 & 1 == 1,
                test_target_failure: p >> 3 & 1 == 1,
            });
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The typed items of `rec` as `(FRN, bytes)` in FRN order.
pub(crate) fn encode_items(rec: &Cat019) -> Result<Items, ItemError> {
    let mut o: Items = Vec::new();
    o.push((1, vec![rec.source.sac, rec.source.sic]));
    o.push((2, vec![rec.message_type]));
    if let Some(t) = rec.time_of_day {
        let mut v = Vec::new();
        emit_u(&mut v, t, 24, 3).map_err(|k| (3, k))?;
        o.push((3, v));
    }
    if let Some(s) = &rec.status {
        let p = pack_u(u32::from(s.nogo), 2).map_err(|k| (4, k))? << 6
            | flag(s.overload, 5)
            | flag(s.time_invalid, 4)
            | flag(s.test_target_failure, 3);
        o.push((4, vec![p as u8]));
    }
    Ok(o)
}
