//! Capacity-preserving copies for one in-memory runtime transaction.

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
