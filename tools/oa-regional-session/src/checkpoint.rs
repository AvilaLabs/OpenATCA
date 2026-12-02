//! Capacity-preserving copies for one in-memory runtime transaction.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};

/// A hasher for the small integer cell keys of the terrain-warning tables. The keys come from
/// positions on a grid, not from a peer, so the keyed SipHash of the standard map buys nothing and
/// costs a third of a lookup. Each word is folded in with a multiply, and the end mixes the high
/// bits down (hashbrown takes both ends of the hash). Equal keys give equal hashes, so a map
/// answers every lookup as it does with any hasher; only its iteration order differs. The hasher
/// is unkeyed, so keys chosen to collide could slow a lookup, never change its answer; the keys
/// are bounded grid cells.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CellHasher(u64);

const CELL_MUL: u64 = 0x9E37_79B9_7F4A_7C15;
/// The state of a hasher that has taken no word: not zero, so that a zero word changes it.
const CELL_SEED: u64 = 0x2545_F491_4F6C_DD1D;

impl CellHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(26) ^ word).wrapping_mul(CELL_MUL);
    }
}

impl Hasher for CellHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.add(u64::from(b));
        }
    }
    fn write_i32(&mut self, v: i32) {
        self.add(u64::from(v as u32));
    }
    fn write_u32(&mut self, v: u32) {
        self.add(u64::from(v));
    }
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

/// The [`BuildHasher`] of [`CellHasher`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CellHash;

impl BuildHasher for CellHash {
    type Hasher = CellHasher;
    fn build_hasher(&self) -> CellHasher {
        CellHasher(CELL_SEED)
    }
}

/// A map or set keyed by grid cells.
pub(crate) type CellMap<K, V> = HashMap<K, V, CellHash>;
pub(crate) type CellSet<K> = HashSet<K, CellHash>;

pub(crate) fn clone_vec<T: Clone>(source: &[T], capacity: usize) -> Result<Vec<T>, String> {
    if capacity < source.len() {
        return Err("transaction checkpoint capacity is below its live length".into());
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(capacity)
        .map_err(|_| "transaction checkpoint allocation refused")?;
    copy.extend(source.iter().cloned());
    if copy.capacity() < capacity {
        return Err("transaction checkpoint did not preserve its allocation envelope".into());
    }
    Ok(copy)
}

pub(crate) fn clone_string(source: &str, capacity: usize) -> Result<String, String> {
    if capacity < source.len() {
        return Err("transaction checkpoint string capacity is below its live length".into());
    }
    let mut copy = String::new();
    copy.try_reserve_exact(capacity)
        .map_err(|_| "transaction checkpoint string allocation refused")?;
    copy.push_str(source);
    if copy.capacity() < capacity {
        return Err(
            "transaction checkpoint did not preserve its string allocation envelope".into(),
        );
    }
    Ok(copy)
}

pub(crate) fn clone_map<K, V: Clone, S>(
    source: &HashMap<K, V, S>,
) -> Result<HashMap<K, V, S>, String>
where
    K: Clone + Eq + Hash,
    S: BuildHasher + Default,
{
    clone_map_with(source, |value| Ok(value.clone()))
}

pub(crate) fn clone_map_with<K, V, S>(
    source: &HashMap<K, V, S>,
    mut clone_value: impl FnMut(&V) -> Result<V, String>,
) -> Result<HashMap<K, V, S>, String>
where
    K: Clone + Eq + Hash,
    S: BuildHasher + Default,
{
    let mut copy = HashMap::with_hasher(S::default());
    copy.try_reserve(source.capacity())
        .map_err(|_| "transaction checkpoint allocation refused")?;
    for (key, value) in source {
        copy.insert(key.clone(), clone_value(value)?);
    }
    if copy.capacity() < source.capacity() {
        return Err("transaction checkpoint did not preserve its allocation envelope".into());
    }
    Ok(copy)
}

pub(crate) fn clone_set<T, S>(source: &HashSet<T, S>) -> Result<HashSet<T, S>, String>
where
    T: Clone + Eq + Hash,
    S: BuildHasher + Default,
{
    let mut copy = HashSet::with_hasher(S::default());
    copy.try_reserve(source.capacity())
        .map_err(|_| "transaction checkpoint allocation refused")?;
    copy.extend(source.iter().cloned());
    if copy.capacity() < source.capacity() {
        return Err("transaction checkpoint did not preserve its allocation envelope".into());
    }
    Ok(copy)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn hash_of(k: (i32, i32)) -> u64 {
        CellHash.hash_one(k)
    }

    // REQ: OA-MSAW-058
    #[test]
    fn the_cell_map_answers_every_lookup_as_the_standard_map_does() {
        let mut x = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut cells: CellMap<(i32, i32), u64> = CellMap::default();
        let mut std_map: HashMap<(i32, i32), u64> = HashMap::new();
        let mut set: CellSet<(i32, i32)> = CellSet::default();
        for i in 0..20_000u64 {
            // Cell keys: clustered near each other, with the extremes of the range now and then.
            let k = match next() % 8 {
                0 => (i32::MIN, i32::MAX),
                1 => (0, 0),
                _ => ((next() % 400) as i32 - 200, (next() % 400) as i32 - 200),
            };
            assert_eq!(cells.insert(k, i), std_map.insert(k, i));
            set.insert(k);
        }
        assert_eq!(cells.len(), std_map.len());
        assert_eq!(set.len(), std_map.len());
        for a in -210..210 {
            for b in -210..210 {
                assert_eq!(cells.get(&(a, b)), std_map.get(&(a, b)));
                assert_eq!(set.contains(&(a, b)), std_map.contains_key(&(a, b)));
            }
        }
        let copy = clone_map(&cells).expect("the copy fits");
        assert_eq!(copy.len(), cells.len());
        assert!(copy.iter().all(|(k, v)| cells.get(k) == Some(v)));
        let set_copy = clone_set(&set).expect("the copy fits");
        assert_eq!(set_copy, set);
    }

    // REQ: OA-MSAW-058
    #[test]
    fn every_integer_width_and_byte_string_changes_the_hash() {
        let h = |f: &dyn Fn(&mut CellHasher)| {
            let mut x = CellHash.build_hasher();
            f(&mut x);
            x.finish()
        };
        // The exact hashes: the seed, one word, and a key of two words.
        assert_eq!(h(&|_| {}), 0x2545_F491_6A29_298C);
        assert_eq!(h(&|x| x.write_u32(1)), 0x46D1_BD6B_1112_9524);
        assert_eq!(CellHash.hash_one((3i32, -4i32)), 0xB421_E13E_915E_48C9);
        let (a, b) = (h(&|x| x.write_u32(1)), h(&|x| x.write_u32(2)));
        assert!(a != 0 && b != 0 && a != b);
        let (a, b) = (h(&|x| x.write_u64(1)), h(&|x| x.write_u64(2)));
        assert!(a != 0 && b != 0 && a != b);
        let (a, b) = (h(&|x| x.write_usize(1)), h(&|x| x.write_usize(2)));
        assert!(a != 0 && b != 0 && a != b);
        let (a, b) = (h(&|x| x.write_i32(1)), h(&|x| x.write_i32(2)));
        assert!(a != 0 && b != 0 && a != b);
        let (a, b) = (h(&|x| x.write(b"ab")), h(&|x| x.write(b"ba")));
        assert!(a != 0 && b != 0 && a != b);
        assert_eq!(h(&|x| x.write(b"ab")), h(&|x| x.write(b"ab")));
        assert_ne!(h(&|x| x.write(b"")), h(&|x| x.write(b"\0")));
        // Words are folded in order, and the same word is the same on every width of the word.
        assert_ne!(
            h(&|x| {
                x.write_u32(1);
                x.write_u32(2);
            }),
            h(&|x| {
                x.write_u32(2);
                x.write_u32(1);
            })
        );
        assert_eq!(h(&|x| x.write_u32(7)), h(&|x| x.write_u64(7)));
        assert_eq!(h(&|x| x.write_usize(7)), h(&|x| x.write_u64(7)));
        assert_eq!(h(&|x| x.write_i32(7)), h(&|x| x.write_u32(7)));
    }

    // REQ: OA-MSAW-058
    #[test]
    fn equal_cell_keys_hash_equal_and_neighbours_do_not_collide() {
        assert_eq!(hash_of((3, -4)), hash_of((3, -4)));
        assert_ne!(hash_of((3, -4)), hash_of((-4, 3)));
        assert_ne!(hash_of((0, 0)), hash_of((0, 1)));
        assert_ne!(hash_of((0, 0)), hash_of((1, 0)));
        // A block of neighbouring cells has a hash for each, in both ends of the word.
        let mut seen = HashSet::new();
        let mut low = HashSet::new();
        for a in 0..100 {
            for b in 0..100 {
                let h = hash_of((a, b));
                seen.insert(h);
                low.insert(h & 0xFFFF);
            }
        }
        assert_eq!(seen.len(), 10_000);
        assert!(low.len() > 7_000, "{}", low.len());
    }
}
