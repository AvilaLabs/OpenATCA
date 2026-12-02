//! The generic core (Part 1 Ed 3.1 chapter 5): data block framing, the FSPEC, and the walk of
//! any item described by a [`Field`]. Core (pure): bytes in, spans or bytes out, no I/O (B1).
//!
//! # Decisions where the specification leaves room
//!
//! * Blocking: every category here is blocked (CAT, LEN, one or more records), the layout of
//!   Part 1 5.2.2. The records of a block must tile it exactly: the last record ends at LEN.
//! * A record with an empty FSPEC (no bit set) is refused ([`ErrorKind::EmptyFspec`]); so is a
//!   record without the data source identifier (the FRNs of [`Uap::mandatory`]), which the three
//!   categories say shall be present in every record.
//! * An FSPEC that ends with an all-zero octet that is not the only octet is refused: Part 1
//!   5.2.7 uses the extension "when the Data Fields with FRNs greater than seven have to be
//!   transmitted". A compound primary subfield that ends with an all-zero octet is accepted in
//!   an item kept as raw bytes (it round-trips as it came) because real trackers send it (an
//!   I062/390 with its primary extended to a third octet that sets no bit; Part 1 does not ask
//!   for the shortest primary subfield, only that a compound item "shall only be included if at
//!   least one bit is set", which still holds and is still refused); in an item the typed layer
//!   decodes it is refused ([`check_compound_minimal`]), because re-encoding would drop the
//!   octet. Either way `encode(decode(x)) == x` holds for everything accepted.
//! * A repetition factor of zero is refused (Part 1 5.2.5.1.4: "N consecutive subitems", and
//!   every repetitive item here says "at least one").
//! * An explicit-length item (SP, RE) must have a length octet of at least two: a field with no
//!   content is not sent.
//! * An extended item may have more extents than the category currently defines (a later
//!   edition may add some) up to [`MAX_EXTENSIONS`] octets; beyond that the FX chain is called
//!   unterminated.

use crate::error::{AsterixError, ErrorKind, NO_ITEM, NO_RECORD};
use crate::uap::{compound_subs, slot_of, uap_for_edition, Cat021Edition, Field, Kind, Slot, Uap};

/// Part 1 5.2.2: the LEN field has two octets, so a block is at most 65 535 octets.
pub const MAX_BLOCK_LEN: usize = 65_535;
/// CAT (one octet) and LEN (two octets).
pub const BLOCK_HEADER_LEN: usize = 3;
/// The shortest record: one FSPEC octet and the two-octet data source identifier.
pub const MIN_RECORD_LEN: usize = 3;
/// Records per block: the block limit over the shortest record.
pub const MAX_RECORDS_PER_BLOCK: usize = (MAX_BLOCK_LEN - BLOCK_HEADER_LEN) / MIN_RECORD_LEN;
/// Octets (extents of the item's chunk size) in one extended item. The longest chain the
/// categories define is the eight extensions of I021/090; the rest is margin for later editions.
pub const MAX_EXTENSIONS: usize = 32;
/// A repetition factor is one octet, so at most 255 repetitions.
pub const MAX_REPETITIONS: usize = 255;
/// Octets of a compound primary subfield: I021/295 and I062/295 need five at most.
pub const MAX_PRIMARY_OCTETS: usize = 8;

/// Where an item sits in the input. Plain data (A1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct Span {
    pub frn: u8,
    pub start: usize,
    pub end: usize,
}

/// One record's items in FRN order.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct RawRecord {
    pub spans: Vec<Span>,
}

/// A block split into records; the item bytes are still in the caller's buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct RawBlock {
    pub cat: u8,
    /// LEN of the block, the number of octets it occupies in the input.
    pub len: usize,
    pub records: Vec<RawRecord>,
}

/// A failure inside an item, before the item's place is known.
#[derive(Debug, Clone, Copy)]
struct Fail {
    kind: ErrorKind,
    sub: u8,
    at: usize,
}

fn fail(kind: ErrorKind, at: usize) -> Fail {
    Fail { kind, sub: 0, at }
}

fn byte(buf: &[u8], at: usize) -> Option<u8> {
    buf.get(at).copied()
}

/// The end of the item that starts at `start`, or why it is malformed.
fn walk_field(buf: &[u8], start: usize, field: &Field) -> Result<usize, Fail> {
    let end = match field.kind {
        Kind::Fixed(n) => {
            let end = start + usize::from(n);
            if end > buf.len() {
                return Err(fail(ErrorKind::Truncated, start));
            }
            end
        }
        Kind::Extended(chunk) => walk_extended(buf, start, usize::from(chunk))?,
        Kind::Repetitive { size } => {
            let Some(n) = byte(buf, start) else {
                return Err(fail(ErrorKind::Truncated, start));
            };
            if n == 0 {
                return Err(fail(ErrorKind::ZeroRepetition, start));
            }
            let end = start + 1 + usize::from(n) * usize::from(size);
            if end > buf.len() {
                return Err(fail(ErrorKind::Truncated, start));
            }
            end
        }
        Kind::Explicit => {
            let Some(n) = byte(buf, start) else {
                return Err(fail(ErrorKind::Truncated, start));
            };
            let end = start + usize::from(n);
            if n < 2 || end > buf.len() {
                return Err(fail(ErrorKind::ExplicitLengthInvalid, start));
            }
            end
        }
        Kind::Compound(subs) => walk_compound(buf, start, subs)?,
    };
    for s in field.spare {
        if let Some(b) = byte(buf, start + usize::from(s.octet)) {
            if usize::from(s.octet) < end - start && b & s.mask != 0 {
                return Err(fail(ErrorKind::SpareBitSet, start + usize::from(s.octet)));
            }
        }
    }
    Ok(end)
}

fn walk_extended(buf: &[u8], start: usize, chunk: usize) -> Result<usize, Fail> {
    let mut at = start;
    for _ in 0..MAX_EXTENSIONS {
        let last = at + chunk - 1;
        let Some(b) = byte(buf, last) else {
            return Err(fail(ErrorKind::ExtensionUnterminated, start));
        };
        at += chunk;
        if b & 1 == 0 {
            return Ok(at);
        }
    }
    Err(fail(ErrorKind::ExtensionUnterminated, start))
}

fn walk_compound(buf: &[u8], start: usize, subs: &[Field]) -> Result<usize, Fail> {
    // Primary subfield: one octet per seven subitems, extended by FX.
    let defined_octets = subs.len().div_ceil(7);
    let mut at = start;
    let mut octets = 0usize;
    loop {
        let Some(b) = byte(buf, at) else {
            return Err(fail(ErrorKind::Truncated, start));
        };
        octets += 1;
        at += 1;
        if b & 1 == 0 {
            break;
        }
        if octets >= defined_octets || octets >= MAX_PRIMARY_OCTETS {
            // FX set on the last octet that has defined subitems: the next octet could only
            // describe subitems the category does not define.
            return Err(Fail {
                kind: ErrorKind::UnknownSubitem,
                sub: 0,
                at: at - 1,
            });
        }
    }
    let primary_end = at;
    let mut any = false;
    for i in 0..octets * 7 {
        let Some(b) = byte(buf, start + i / 7) else {
            return Err(fail(ErrorKind::Truncated, start));
        };
        if b & (0x80 >> (i % 7)) == 0 {
            continue;
        }
        any = true;
        let sub = u8::try_from(i + 1).unwrap_or(u8::MAX);
        let Some(f) = subs.get(i) else {
            return Err(Fail {
                kind: ErrorKind::UnknownSubitem,
                sub,
                at: start + i / 7,
            });
        };
        at = match walk_field(buf, at, f) {
            Ok(e) => e,
            Err(mut e) => {
                if e.sub == 0 {
                    e.sub = sub;
                }
                return Err(e);
            }
        };
    }
    if !any {
        return Err(fail(ErrorKind::EmptyCompound, start));
    }
    debug_assert!(at >= primary_end);
    Ok(at)
}

/// Refuses a compound item (slot `frn` of `uap`) whose primary subfield ends with an all-zero
/// octet that is not the only octet. The typed layer calls it for the compound items it decodes
/// into fields, since the encoder writes the shortest primary subfield.
/// The error is the index of the offending octet within the item.
pub(crate) fn check_compound_minimal(uap: &Uap, frn: u8, bytes: &[u8]) -> Result<(), usize> {
    if compound_subs(uap, frn).is_empty() {
        return Ok(());
    }
    for (i, &b) in bytes.iter().enumerate() {
        if b & 1 == 0 {
            return if i > 0 && b & 0xFE == 0 {
                Err(i)
            } else {
                Ok(())
            };
        }
    }
    Ok(())
}

/// The subitems of a compound item: `(zero-based subitem index, start, end)` in `buf`, which
/// holds exactly the compound item. Used by the typed decoders of compound items.
pub(crate) fn compound_parts(
    buf: &[u8],
    subs: &[Field],
) -> Result<Vec<(usize, usize, usize)>, ErrorKind> {
    let mut at = 0usize;
    let mut octets = 0usize;
    loop {
        let b = byte(buf, at).ok_or(ErrorKind::Truncated)?;
        octets += 1;
        at += 1;
        if b & 1 == 0 {
            break;
        }
    }
    let mut parts = Vec::new();
    for i in 0..octets * 7 {
        let b = byte(buf, i / 7).ok_or(ErrorKind::Truncated)?;
        if b & (0x80 >> (i % 7)) == 0 {
            continue;
        }
        let f = subs.get(i).ok_or(ErrorKind::UnknownSubitem)?;
        let end = walk_field(buf, at, f).map_err(|e| e.kind)?;
        parts.push((i, at, end));
        at = end;
    }
    Ok(parts)
}

/// Builds a compound item from `(subitem index, bytes)` pairs in ascending index order: the
/// primary subfield with the fewest octets that holds the highest index, then the subitems.
pub(crate) fn compound_join(parts: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let top = parts.iter().map(|p| p.0).max().unwrap_or(0);
    let octets = top / 7 + 1;
    let mut out = vec![0u8; octets];
    for (i, _) in parts {
        if let Some(b) = out.get_mut(i / 7) {
            *b |= 0x80 >> (i % 7);
        }
    }
    for o in 0..octets.saturating_sub(1) {
        if let Some(b) = out.get_mut(o) {
            *b |= 1;
        }
    }
    for (_, bytes) in parts {
        out.extend_from_slice(bytes);
    }
    out
}

/// Limit: FRNs set in one FSPEC (the longest UAP has 49 slots).
pub(crate) const MAX_FRNS: usize = 64;

/// The FRNs set in an FSPEC, in `frns[..n]`, and the offset just past it: `(n, offset)`.
fn parse_fspec(
    buf: &[u8],
    start: usize,
    uap: &Uap,
    frns: &mut [u8; MAX_FRNS],
) -> Result<(usize, usize), (ErrorKind, usize)> {
    let max_octets = uap.slots.len() / 7;
    let mut n = 0usize;
    let mut at = start;
    let mut octets = 0usize;
    loop {
        let Some(b) = byte(buf, at) else {
            return Err((ErrorKind::Truncated, at));
        };
        for bit in 0..7 {
            if b & (0x80 >> bit) == 0 {
                continue;
            }
            let frn = u8::try_from(octets * 7 + bit + 1).unwrap_or(u8::MAX);
            match slot_of(uap, frn) {
                Some(Slot::Unused) | None => {
                    return Err((ErrorKind::UnknownUapSlot { frn }, at));
                }
                Some(_) => match frns.get_mut(n) {
                    Some(slot) => *slot = frn,
                    None => return Err((ErrorKind::FspecTooLong, at)),
                },
            }
            n += 1;
        }
        octets += 1;
        at += 1;
        if b & 1 == 0 {
            if octets > 1 && b & 0xFE == 0 {
                return Err((ErrorKind::FspecNotMinimal, at - 1));
            }
            break;
        }
        if octets >= max_octets {
            return Err((ErrorKind::FspecTooLong, at - 1));
        }
    }
    if n == 0 {
        return Err((ErrorKind::EmptyFspec, start));
    }
    Ok((n, at))
}

fn err(cat: u8, record: u32, item: u16, sub: u8, offset: usize, kind: ErrorKind) -> AsterixError {
    AsterixError {
        cat,
        record,
        item,
        sub,
        offset,
        kind,
    }
}

fn item_id(slot: &Slot) -> u16 {
    match slot {
        Slot::Item { id, .. } => *id,
        // SP and RE have no number; the FRN is reported through the offset.
        _ => NO_ITEM,
    }
}

/// Splits one record that starts at `start` in `buf` (which ends where the block ends) into
/// `spans[..n]`. Returns `(n, end of the record)`. `base` is added to offsets in errors. No
/// allocation.
pub(crate) fn walk_record(
    buf: &[u8],
    start: usize,
    uap: &Uap,
    index: u32,
    base: usize,
    spans: &mut [Span; MAX_FRNS],
) -> Result<(usize, usize), AsterixError> {
    let cat = uap.cat;
    let mut frns = [0u8; MAX_FRNS];
    let (n, mut at) = parse_fspec(buf, start, uap, &mut frns)
        .map_err(|(k, o)| err(cat, index, NO_ITEM, 0, base + o, k))?;
    let frns = frns.get(..n).unwrap_or(&[]);
    for m in uap.mandatory {
        if !frns.contains(m) {
            return Err(err(
                cat,
                index,
                NO_ITEM,
                0,
                base + start,
                ErrorKind::MissingMandatory { frn: *m },
            ));
        }
    }
    for (i, &frn) in frns.iter().enumerate() {
        let Some(slot) = slot_of(uap, frn) else {
            return Err(err(
                cat,
                index,
                NO_ITEM,
                0,
                base + at,
                ErrorKind::UnknownUapSlot { frn },
            ));
        };
        let explicit = Field {
            kind: Kind::Explicit,
            spare: &[],
        };
        let field = match slot {
            Slot::Item { field, .. } => field,
            Slot::Re | Slot::Sp => &explicit,
            Slot::Unused => {
                return Err(err(
                    cat,
                    index,
                    NO_ITEM,
                    0,
                    base + at,
                    ErrorKind::UnknownUapSlot { frn },
                ))
            }
        };
        let end = walk_field(buf, at, field)
            .map_err(|f| err(cat, index, item_id(slot), f.sub, base + f.at, f.kind))?;
        if let Some(s) = spans.get_mut(i) {
            *s = Span {
                frn,
                start: at,
                end,
            };
        }
        at = end;
    }
    Ok((n, at))
}

/// Walks the framing of one data block at the start of `buf` and calls `each(body, uap, spans,
/// index)` for every record, in order, with the record's items in FRN order. Returns the
/// category, LEN and number of records. A refusal stops the walk; records before it have
/// already been passed to `each`. No allocation. `base` is added to offsets in errors.
pub(crate) fn walk_block<F>(
    buf: &[u8],
    base: usize,
    ed: Cat021Edition,
    mut each: F,
) -> Result<(u8, usize, usize), AsterixError>
where
    F: FnMut(&[u8], &Uap, &[Span], u32) -> Result<(), AsterixError>,
{
    let (Some(&cat), Some(&l0), Some(&l1)) = (buf.first(), buf.get(1), buf.get(2)) else {
        return Err(err(
            buf.first().copied().unwrap_or(0),
            NO_RECORD,
            NO_ITEM,
            0,
            base + buf.len(),
            ErrorKind::Truncated,
        ));
    };
    let len = usize::from(u16::from_be_bytes([l0, l1]));
    if len < BLOCK_HEADER_LEN {
        return Err(err(
            cat,
            NO_RECORD,
            NO_ITEM,
            0,
            base + 1,
            ErrorKind::BlockLengthBelowHeader,
        ));
    }
    if len > buf.len() {
        return Err(err(
            cat,
            NO_RECORD,
            NO_ITEM,
            0,
            base + 1,
            ErrorKind::BlockLengthExceedsInput,
        ));
    }
    let Some(uap) = uap_for_edition(cat, ed) else {
        return Err(err(
            cat,
            NO_RECORD,
            NO_ITEM,
            0,
            base,
            ErrorKind::UnsupportedCategory,
        ));
    };
    let body = buf.get(..len).unwrap_or(buf);
    if len == BLOCK_HEADER_LEN {
        return Err(err(
            cat,
            NO_RECORD,
            NO_ITEM,
            0,
            base + BLOCK_HEADER_LEN,
            ErrorKind::EmptyBlock,
        ));
    }
    let mut spans = [Span {
        frn: 0,
        start: 0,
        end: 0,
    }; MAX_FRNS];
    let mut count = 0usize;
    let mut at = BLOCK_HEADER_LEN;
    while at < len {
        let index = u32::try_from(count).unwrap_or(u32::MAX);
        if count >= MAX_RECORDS_PER_BLOCK {
            return Err(err(
                cat,
                index,
                NO_ITEM,
                0,
                base + at,
                ErrorKind::TooManyRecords,
            ));
        }
        let (n, next) = walk_record(body, at, uap, index, base, &mut spans)?;
        each(body, uap, spans.get(..n).unwrap_or(&[]), index)?;
        count += 1;
        at = next;
    }
    Ok((cat, len, count))
}

/// Parses one data block at the start of `buf`. `base` is the offset of `buf[0]` in the
/// caller's stream; offsets in errors include it. The bytes after LEN are not looked at.
pub fn parse_block(buf: &[u8], base: usize) -> Result<RawBlock, AsterixError> {
    parse_block_with(buf, base, Cat021Edition::Ed27)
}

/// [`parse_block`] with CAT021 read as edition `ed`.
pub fn parse_block_with(
    buf: &[u8],
    base: usize,
    ed: Cat021Edition,
) -> Result<RawBlock, AsterixError> {
    let mut records = Vec::new();
    let (cat, len, _) = walk_block(buf, base, ed, |_, _, spans, _| {
        records.push(RawRecord {
            spans: spans.to_vec(),
        });
        Ok(())
    })?;
    Ok(RawBlock { cat, len, records })
}

/// Validates a raw item (the bytes after the FSPEC) against its slot: it must be exactly one
/// well-formed item. Used by the encoder so a raw item never produces a block the decoder
/// refuses.
pub(crate) fn check_item(uap: &Uap, frn: u8, bytes: &[u8]) -> Result<(), ErrorKind> {
    let explicit = Field {
        kind: Kind::Explicit,
        spare: &[],
    };
    let field = match slot_of(uap, frn) {
        Some(Slot::Item { field, .. }) => field,
        Some(Slot::Re | Slot::Sp) => &explicit,
        _ => return Err(ErrorKind::UnknownFrn { frn }),
    };
    match walk_field(bytes, 0, field) {
        Ok(end) if end == bytes.len() => Ok(()),
        Ok(_) => Err(ErrorKind::InvalidValue),
        Err(f) => Err(f.kind),
    }
}

/// The item number of `frn` in `uap` (0 for SP, RE and unknown slots).
pub(crate) fn item_number(uap: &Uap, frn: u8) -> u16 {
    slot_of(uap, frn).map(item_id).unwrap_or(NO_ITEM)
}

/// Assembles one record from items in ascending FRN order: the FSPEC, then the items.
pub(crate) fn assemble_record(items: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let top = items.iter().map(|i| usize::from(i.0)).max().unwrap_or(1);
    let octets = top.saturating_sub(1) / 7 + 1;
    let mut out = vec![0u8; octets];
    for (frn, _) in items {
        let ix = usize::from(*frn).saturating_sub(1);
        if let Some(b) = out.get_mut(ix / 7) {
            *b |= 0x80 >> (ix % 7);
        }
    }
    for o in 0..octets.saturating_sub(1) {
        if let Some(b) = out.get_mut(o) {
            *b |= 1;
        }
    }
    for (_, bytes) in items {
        out.extend_from_slice(bytes);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::uap::{UAP_021, UAP_062};

    // REQ: OA-AST-089
    #[test]
    fn compound_primary_minimal_check_refuses_only_a_trailing_zero_after_the_first() {
        // I062/290 is FRN 14, a compound item.
        let chk = |b: &[u8]| check_compound_minimal(&UAP_062, 14, b);
        // A single all-zero octet at index 0 is not refused here (the walk refuses an empty
        // compound item on its own).
        assert_eq!(chk(&[0x00]), Ok(()));
        // The first octet with a set bit and no FX ends the primary.
        assert_eq!(chk(&[0x80]), Ok(()));
        // FX set, then an all-zero octet at index 1: refused, naming index 1.
        assert_eq!(chk(&[0x01, 0x00, 0xAA]), Err(1));
        assert_eq!(chk(&[0x81, 0x00]), Err(1));
        // FX with FX bit only is not all-zero: `0x01` counts as a bit pattern with FX, and the
        // chain goes on; a following octet with a set bit ends it fine.
        assert_eq!(chk(&[0x81, 0x02]), Ok(()));
        // The offending octet is the one that ends the chain, wherever it is.
        assert_eq!(chk(&[0x81, 0x01, 0x00]), Err(2));
        assert_eq!(chk(&[0x81, 0x01, 0x40]), Ok(()));
        // The octets after the primary are not looked at.
        assert_eq!(chk(&[0x80, 0x00, 0x00]), Ok(()));
        // Nothing, or a chain that never ends in the bytes: nothing to refuse.
        assert_eq!(chk(&[]), Ok(()));
        assert_eq!(chk(&[0x81, 0x81]), Ok(()));
        // A slot that is not a compound item is never refused.
        assert_eq!(check_compound_minimal(&UAP_021, 2, &[0x01, 0x00]), Ok(()));
        assert_eq!(check_compound_minimal(&UAP_062, 1, &[0x01, 0x00]), Ok(()));
    }
}

#[cfg(kani)]
#[path = "proofs_wire.rs"]
mod proofs;
