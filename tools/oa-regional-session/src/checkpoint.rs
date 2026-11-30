//! Capacity-preserving copies for one in-memory runtime transaction.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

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

pub(crate) fn clone_map<K, V: Clone>(source: &HashMap<K, V>) -> Result<HashMap<K, V>, String>
where
    K: Clone + Eq + Hash,
{
    clone_map_with(source, |value| Ok(value.clone()))
}

pub(crate) fn clone_map_with<K, V>(
    source: &HashMap<K, V>,
    mut clone_value: impl FnMut(&V) -> Result<V, String>,
) -> Result<HashMap<K, V>, String>
where
    K: Clone + Eq + Hash,
{
    let mut copy = HashMap::new();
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

pub(crate) fn clone_set<T>(source: &HashSet<T>) -> Result<HashSet<T>, String>
where
    T: Clone + Eq + Hash,
{
    let mut copy = HashSet::new();
    copy.try_reserve(source.capacity())
        .map_err(|_| "transaction checkpoint allocation refused")?;
    copy.extend(source.iter().cloned());
    if copy.capacity() < source.capacity() {
        return Err("transaction checkpoint did not preserve its allocation envelope".into());
    }
    Ok(copy)
}
