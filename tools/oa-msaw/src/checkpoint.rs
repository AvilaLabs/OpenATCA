use std::collections::{HashMap, HashSet};
use std::hash::Hash;

pub(crate) fn clone_vec<T: Clone>(source: &[T], capacity: usize) -> Option<Vec<T>> {
    if capacity < source.len() {
        return None;
    }
    let mut copy = Vec::new();
    copy.try_reserve_exact(capacity).ok()?;
    copy.extend(source.iter().cloned());
    (copy.capacity() >= capacity).then_some(copy)
}

pub(crate) fn clone_map<K, V: Clone>(source: &HashMap<K, V>) -> Option<HashMap<K, V>>
where
    K: Clone + Eq + Hash,
{
    clone_map_with(source, |value| Some(value.clone()))
}

pub(crate) fn clone_map_with<K, V>(
    source: &HashMap<K, V>,
    mut clone_value: impl FnMut(&V) -> Option<V>,
) -> Option<HashMap<K, V>>
where
    K: Clone + Eq + Hash,
{
    let mut copy = HashMap::new();
    copy.try_reserve(source.capacity()).ok()?;
    for (key, value) in source {
        copy.insert(key.clone(), clone_value(value)?);
    }
    (copy.capacity() >= source.capacity()).then_some(copy)
}

pub(crate) fn clone_set<T>(source: &HashSet<T>) -> Option<HashSet<T>>
where
    T: Clone + Eq + Hash,
{
    let mut copy = HashSet::new();
    copy.try_reserve(source.capacity()).ok()?;
    copy.extend(source.iter().cloned());
    (copy.capacity() >= source.capacity()).then_some(copy)
}
