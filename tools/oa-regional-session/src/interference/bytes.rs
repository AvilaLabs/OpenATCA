//! The grid of the position check as bytes (OA-REG-158): its cells, the areas listed and the
//! counts.

use super::*;
use crate::state_column::{column_decode, column_encode};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

fn kind_encode(enc: &mut Enc, kind: AreaKind) {
    enc.u8(match kind {
        AreaKind::Disagreement => 0,
        AreaKind::Integrity => 1,
    });
}

fn kind_decode(dec: &mut Dec<'_>) -> Result<AreaKind, CodecError> {
    match dec.u8()? {
        0 => Ok(AreaKind::Disagreement),
        1 => Ok(AreaKind::Integrity),
        tag => Err(CodecError::UnknownTag("area kind", tag)),
    }
}

impl Interference {
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let Interference {
            cells,
            areas,
            unlisted,
            counts,
        } = self;
        enc.usize(cells.len());
        for cell in cells {
            #[rustfmt::skip]
            let Cell {
                lat_cell, lon_cell, kind, members, len, active, peak, first_ns, last_ns,
            } = cell;
            enc.i32(*lat_cell);
            enc.i32(*lon_cell);
            kind_encode(enc, *kind);
            for (address, first, last) in members {
                enc.u32(*address);
                enc.i64(*first);
                enc.i64(*last);
            }
            enc.usize(*len);
            enc.bool(*active);
            enc.u16(*peak);
            enc.i64(*first_ns);
            enc.i64(*last_ns);
        }
        column_encode(enc, areas, |enc, area| {
            #[rustfmt::skip]
            let Area {
                lat_cell, lon_cell, kind, aircraft, first_ns, last_ns,
            } = area;
            enc.i32(lat_cell);
            enc.i32(lon_cell);
            kind_encode(enc, kind);
            enc.u16(aircraft);
            enc.i64(first_ns);
            enc.i64(last_ns);
        });
        enc.u32(*unlisted);
        let GridCounts {
            events,
            cells_full,
            begun,
            cleared,
        } = counts;
        for n in [events, cells_full, begun, cleared] {
            enc.u64(*n);
        }
    }

    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.cells.clear();
        for _ in 0..dec.len(MAX_CELLS, "check.cells")? {
            let (lat_cell, lon_cell) = (dec.i32()?, dec.i32()?);
            let kind = kind_decode(dec)?;
            let mut members = [(0u32, 0i64, 0i64); MEMBERS];
            for member in &mut members {
                *member = (dec.u32()?, dec.i64()?, dec.i64()?);
            }
            let len = dec.usize()?;
            refuse_unless(len <= MEMBERS, "check.members")?;
            self.cells.push(Cell {
                lat_cell,
                lon_cell,
                kind,
                members,
                len,
                active: dec.bool()?,
                peak: dec.u16()?,
                first_ns: dec.i64()?,
                last_ns: dec.i64()?,
            });
        }
        column_decode(dec, &mut self.areas, 0..=MAX_AREAS, "check.areas", |dec| {
            Ok(Area {
                lat_cell: dec.i32()?,
                lon_cell: dec.i32()?,
                kind: kind_decode(dec)?,
                aircraft: dec.u16()?,
                first_ns: dec.i64()?,
                last_ns: dec.i64()?,
            })
        })?;
        self.unlisted = dec.u32()?;
        self.counts = GridCounts {
            events: dec.u64()?,
            cells_full: dec.u64()?,
            begun: dec.u64()?,
            cleared: dec.u64()?,
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-REG-158
    #[test]
    fn a_cell_with_more_members_than_it_holds_is_refused_by_name() {
        let mut enc = Enc::new();
        enc.usize(1);
        enc.i32(1);
        enc.i32(2);
        enc.u8(0);
        for _ in 0..MEMBERS {
            enc.u32(0);
            enc.i64(0);
            enc.i64(0);
        }
        enc.usize(MEMBERS + 1);
        let read = Interference::new().state_decode(&mut Dec::new(&enc.bytes));
        assert_eq!(read, Err(CodecError::BadValue("check.members")));
    }
}
