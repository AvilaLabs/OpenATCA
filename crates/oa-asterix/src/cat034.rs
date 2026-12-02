//! ASTERIX category 034, monoradar service messages, Ed 1.29 (Part 2b). Typed decode and encode
//! of the items a feed-liveness check needs (I034/010 data source identifier, I034/000 message
//! type, I034/030 time of day, I034/020 sector number, I034/041 antenna rotation period); the
//! other items the UAP carries are kept as raw bytes. Core (pure).
//!
//! Not carried: I034/050 and I034/060 (compound system status items). A record with either
//! is refused as an unused slot, not skipped, so a status message is never half read.

use crate::common::*;
use crate::error::ErrorKind;

/// I034/000 message type: north marker (5.2.2).
pub const NORTH_MARKER: u8 = 1;
/// I034/000 message type: sector crossing message (5.2.2).
pub const SECTOR_CROSSING: u8 = 2;

/// One CAT034 data record. A7.2 and A3: a short-lived decode result, not a hot collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Cat034 {
    /// I034/010 (mandatory).
    pub source: SourceId,
    /// I034/000 message type, the octet as sent (1 north marker, 2 sector crossing, others
    /// kept as sent). Mandatory; an encoded record always carries it.
    pub message_type: u8,
    /// I034/030 time of day, 1/128 s since midnight (24 bits).
    pub time_of_day: Option<u32>,
    /// I034/020 sector number, 360/256 degrees.
    pub sector: Option<u8>,
    /// I034/041 antenna rotation period, 1/128 s.
    pub rotation_period: Option<u16>,
    /// Items not decoded above (070, 090, 100, 110, 120, SP, RE).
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
pub(crate) fn decode_item(rec: &mut Cat034, frn: u8, b: &[u8]) -> Result<bool, ErrorKind> {
    match frn {
        1 => {
            rec.source = SourceId {
                sac: first(b)?,
                sic: *b.get(1).ok_or(ErrorKind::Truncated)?,
            }
        }
        2 => rec.message_type = first(b)?,
        3 => rec.time_of_day = Some(fixed(b, 3)?),
        4 => rec.sector = Some(first(b)?),
        5 => rec.rotation_period = Some(fixed(b, 2)? as u16),
        _ => return Ok(false),
    }
    Ok(true)
}

/// The typed items of `rec` as `(FRN, bytes)` in FRN order.
pub(crate) fn encode_items(rec: &Cat034) -> Result<Items, ItemError> {
    let mut o: Items = Vec::new();
    o.push((1, vec![rec.source.sac, rec.source.sic]));
    o.push((2, vec![rec.message_type]));
    if let Some(t) = rec.time_of_day {
        let mut v = Vec::new();
        emit_u(&mut v, t, 24, 3).map_err(|k| (3, k))?;
        o.push((3, v));
    }
    if let Some(s) = rec.sector {
        o.push((4, vec![s]));
    }
    if let Some(p) = rec.rotation_period {
        let mut v = Vec::new();
        put(&mut v, u32::from(p), 2);
        o.push((5, v));
    }
    Ok(o)
}
