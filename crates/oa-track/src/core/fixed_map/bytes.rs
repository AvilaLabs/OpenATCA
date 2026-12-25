//! A table as bytes: each entry with the slot it is in, so that the table read back probes and
//! iterates as the written one. Core (pure).

use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

// The caller writes and reads each entry itself: core takes no callback from the shell (B5).
// Within the crate, whose shell holds the tables, so that no generic item is added to what the
// core offers (B5); the fusion's codec, which calls these, is not written yet.
#[cfg_attr(not(test), allow(dead_code))]
impl<K: TableKey, V: Copy> FixedMap<K, V> {
    /// Appends the table's size and counts; the caller appends each of [`FixedMap::placed`] after
    /// them. A table of more than `max_slots` slots, which no reader of the same configuration
    /// would take, is refused as `field`.
    pub(crate) fn encode_head(
        &self,
        max_slots: usize,
        field: &'static str,
        enc: &mut Enc,
    ) -> Result<(), CodecError> {
        let FixedMap {
            slots,
            // The number of slots, less one.
            mask: _,
            len,
            refused,
        } = self;
        refuse_unless(slots.len() <= max_slots, field)?;
        enc.usize(slots.len());
        enc.usize(*len);
        enc.u64(*refused);
        Ok(())
    }

    /// Each entry with the slot it is in, in slot order.
    pub(crate) fn placed(&self) -> impl Iterator<Item = (usize, &K, &V)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(at, slot)| slot.as_ref().map(|(key, value)| (at, key, value)))
    }

    /// Reads what [`FixedMap::encode_head`] wrote, empties the table and gives the number of
    /// entries to [`FixedMap::place`]. A table that has grown since it was made is made again at
    /// the written size, up to `max_slots`.
    pub(crate) fn decode_head(
        &mut self,
        max_slots: usize,
        field: &'static str,
        dec: &mut Dec<'_>,
    ) -> Result<usize, CodecError> {
        let count = dec.len(max_slots, field)?;
        refuse_unless(count >= 2 && count.is_power_of_two(), field)?;
        let len = dec.len(count, field)?;
        self.refused = dec.u64()?;
        self.slots.clear();
        self.slots.resize(count, None);
        self.mask = count - 1;
        self.len = 0;
        Ok(len)
    }

    /// Puts an entry read back into the slot it was in, which must be an empty one.
    pub(crate) fn place(
        &mut self,
        at: usize,
        key: K,
        value: V,
        field: &'static str,
    ) -> Result<(), CodecError> {
        let slot = self.slots.get_mut(at).filter(|slot| slot.is_none());
        *slot.ok_or(CodecError::BadValue(field))? = Some((key, value));
        self.len += 1;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    type Map = FixedMap<u32, u64>;

    /// One step of a run that fills the table, takes keys out and is refused when it is full.
    fn step(map: &mut Map, i: u32) -> (bool, Option<u64>, Vec<(u32, u64)>) {
        let stored = map.insert(i.wrapping_mul(7) % 41, u64::from(i));
        let removed = if i % 3 == 0 {
            map.remove(&((i / 2) % 41))
        } else {
            None
        };
        (stored, removed, map.iter().map(|(k, v)| (*k, *v)).collect())
    }

    fn bytes(map: &Map) -> Vec<u8> {
        let mut enc = Enc::new();
        map.encode_head(16, "map", &mut enc).unwrap();
        for (at, key, value) in map.placed() {
            enc.usize(at);
            enc.u32(*key);
            enc.u64(*value);
        }
        enc.bytes
    }

    fn read(bytes: &[u8], max: usize) -> Result<Map, CodecError> {
        let mut map = Map::new(8);
        let mut dec = Dec::new(bytes);
        for _ in 0..map.decode_head(max, "map", &mut dec)? {
            let at = dec.usize()?;
            map.place(at, dec.u32()?, dec.u64()?, "map")?;
        }
        dec.finish()?;
        Ok(map)
    }

    // Derivation: 30 inserts in a table of 16 slots leave entries that probed past their homes;
    // the order of iteration is the slots', so it is the same only if each entry keeps its slot.
    // REQ: OA-REG-158
    #[test]
    fn a_table_read_back_does_what_the_written_one_does() {
        let mut map = Map::new(16);
        for i in 0..30 {
            step(&mut map, i);
        }
        let written = bytes(&map);
        let mut back = read(&written, 16).unwrap();
        assert!(bytes(&back) == written);
        for i in 30..90 {
            assert_eq!(step(&mut back, i), step(&mut map, i), "step {i}");
            assert!(bytes(&back) == bytes(&map), "step {i}");
        }
        assert!(map.refused() > 0);
        assert_eq!(read(&written, 8).err(), Some(CodecError::BadValue("map")));
        let refused = map.encode_head(8, "map", &mut Enc::new());
        assert_eq!(refused, Err(CodecError::BadValue("map")));
    }
}
