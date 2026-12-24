//! Canonical fixed-width record encoding and hash chaining; shell-only by F1/F6.
use oa_audit_core::{
    validate_event, Action, AuditError, Checkpoint, Event, Record, Role, DETAILS_CAPACITY,
    TARGET_CAPACITY,
};
use oa_sha256::core::sha256::sha256;

pub(crate) const DOMAIN: &[u8] = b"OA-AUDIT-CHAIN-V1\0";
/// The domain of the variable-length record (V2). A V1 file is read and verified as it was; every
/// new file is V2.
pub const DOMAIN_V2: &[u8] = b"OA-AUDIT-CHAIN-V2\0";
/// The domain and the fixed fields before the target: domain, version, sequence, time, principal,
/// role, action and target length.
pub const V2_HEAD_BYTES: usize = DOMAIN_V2.len() + 1 + 8 + 8 + 8 + 1 + 1 + 1;
/// What follows the details in a V2 record: the previous digest, the digest and the record's own
/// length as a little-endian u32, which is how the last record of a file is found.
pub const V2_TAIL_BYTES: usize = 32 + 32 + 4;
/// The shortest V2 record: no target, no details.
pub const V2_MIN_BYTES: usize = V2_HEAD_BYTES + 2 + V2_TAIL_BYTES;
/// The longest V2 record: a full target and full details.
pub const V2_MAX_BYTES: usize =
    V2_HEAD_BYTES + TARGET_CAPACITY + 2 + DETAILS_CAPACITY + V2_TAIL_BYTES;

/// Which record layout a chain is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    V1,
    V2,
}
/// What one watcher poll will verify (`WatchPoller`, `oa-audit-verify watch`). It is not a limit on
/// the log: the log takes records until the sequence number would wrap (row w2-66).
pub const MAX_RECORDS: u64 = 65_536;
pub const RECORD_BYTES: usize =
    DOMAIN.len() + 1 + 8 + 8 + 8 + 1 + 1 + 1 + TARGET_CAPACITY + 2 + DETAILS_CAPACITY + 32 + 32;

/// The chain step in `format`: the record that follows `checkpoint` holding `event`.
///
/// V1 hashes the fixed-width record with a zeroed digest field. V2 hashes every byte of the record
/// before its digest field: the domain, the version (2), the sequence, the time, the principal,
/// the role, the action, the target length and the target as long as that, the details length
/// (u16, little endian) and the details as long as that, and the previous digest. The lengths are
/// inside the hashed bytes, so a record cut short or one whose length fields were changed does not
/// hash to its digest. The digest field and the closing length (u32) are not hashed.
pub(super) fn chain_in(
    format: Format,
    checkpoint: Checkpoint,
    event: Event,
) -> Result<Record, AuditError> {
    validate_event(&event)?;
    let sequence = checkpoint
        .count
        .checked_add(1)
        .ok_or(AuditError::SequenceOverflow)?;
    let record = Record {
        sequence,
        event,
        previous: checkpoint.tail,
        digest: [0; 32],
    };
    let digest = match format {
        Format::V1 => {
            let mut bytes = [0u8; RECORD_BYTES];
            encode_without_hash(&record, &mut bytes)?;
            sha256(&bytes)
        }
        Format::V2 => sha256(&v2_hashed_bytes(&record)?),
    };
    Ok(Record { digest, ..record })
}

/// The bytes of a V2 record that its digest covers: everything before the digest field.
fn v2_hashed_bytes(record: &Record) -> Result<Vec<u8>, AuditError> {
    let event = &record.event;
    let target = event
        .target
        .get(..usize::from(event.target_len))
        .ok_or(AuditError::InvalidEvent)?;
    let details = event
        .details
        .get(..usize::from(event.details_len))
        .ok_or(AuditError::InvalidEvent)?;
    let mut out = Vec::with_capacity(V2_MAX_BYTES);
    out.extend_from_slice(DOMAIN_V2);
    out.push(2);
    out.extend_from_slice(&record.sequence.to_le_bytes());
    out.extend_from_slice(&event.time_ns.to_le_bytes());
    out.extend_from_slice(&event.principal.to_le_bytes());
    out.push(event.role as u8);
    out.push(event.action as u8);
    out.push(event.target_len);
    out.extend_from_slice(target);
    out.extend_from_slice(&event.details_len.to_le_bytes());
    out.extend_from_slice(details);
    out.extend_from_slice(&record.previous);
    Ok(out)
}

/// The V2 bytes of `record`, checked to be the record the chain makes of its event. The check hashes
/// the record again (as does `decode_v2`, which re-encodes what it read), so an append hashes each
/// record twice. A known cost, kept: it is what makes an encoding that is not the chain's refused.
pub(super) fn encode_v2(record: &Record) -> Result<Vec<u8>, AuditError> {
    let expected = chain_in(
        Format::V2,
        Checkpoint {
            count: record
                .sequence
                .checked_sub(1)
                .ok_or(AuditError::InvalidChain)?,
            tail: record.previous,
        },
        record.event,
    )?;
    if expected.sequence != record.sequence || expected.digest != record.digest {
        return Err(AuditError::InvalidChain);
    }
    let mut out = v2_hashed_bytes(record)?;
    out.extend_from_slice(&record.digest);
    let total = u32::try_from(out.len().saturating_add(4)).map_err(|_| AuditError::InvalidChain)?;
    out.extend_from_slice(&total.to_le_bytes());
    Ok(out)
}

/// The record in `bytes`, which must be exactly one V2 record: whole, with its closing length equal
/// to its size, and canonical (the digest is the chain hash of the rest). Anything else is refused.
pub(super) fn decode_v2(bytes: &[u8]) -> Result<Record, AuditError> {
    if bytes.len() < V2_MIN_BYTES || bytes.get(..DOMAIN_V2.len()) != Some(DOMAIN_V2) {
        return Err(AuditError::InvalidChain);
    }
    let mut pos = DOMAIN_V2.len();
    if read_u8(bytes, &mut pos)? != 2 {
        return Err(AuditError::InvalidChain);
    }
    let sequence = read_u64(bytes, &mut pos)?;
    let time_ns = read_u64(bytes, &mut pos)?;
    let principal = read_u64(bytes, &mut pos)?;
    let role = decode_role(read_u8(bytes, &mut pos)?)?;
    let action_code = read_u8(bytes, &mut pos)?;
    let target_len = read_u8(bytes, &mut pos)?;
    if usize::from(target_len) > TARGET_CAPACITY {
        return Err(AuditError::InvalidChain);
    }
    let mut target = [0; TARGET_CAPACITY];
    let end = pos
        .checked_add(usize::from(target_len))
        .ok_or(AuditError::InvalidChain)?;
    target
        .get_mut(..usize::from(target_len))
        .ok_or(AuditError::InvalidChain)?
        .copy_from_slice(bytes.get(pos..end).ok_or(AuditError::InvalidChain)?);
    pos = end;
    let details_len = read_u16(bytes, &mut pos)?;
    if usize::from(details_len) > DETAILS_CAPACITY {
        return Err(AuditError::InvalidChain);
    }
    let mut details = [0; DETAILS_CAPACITY];
    let end = pos
        .checked_add(usize::from(details_len))
        .ok_or(AuditError::InvalidChain)?;
    details
        .get_mut(..usize::from(details_len))
        .ok_or(AuditError::InvalidChain)?
        .copy_from_slice(bytes.get(pos..end).ok_or(AuditError::InvalidChain)?);
    pos = end;
    let mut previous = [0; 32];
    take(bytes, &mut pos, &mut previous)?;
    let mut digest = [0; 32];
    take(bytes, &mut pos, &mut digest)?;
    let mut closing = [0; 4];
    take(bytes, &mut pos, &mut closing)?;
    if pos != bytes.len() || u32::from_le_bytes(closing) as usize != bytes.len() {
        return Err(AuditError::InvalidChain);
    }
    let action = match decode_action(action_code) {
        Ok(action) => action,
        // A whole record that hashes to its digest is of a later program, and is said to be; one
        // that does not is broken like any other.
        Err(_) if hashes_to(bytes, &digest) => return Err(AuditError::UnknownAction(action_code)),
        Err(error) => return Err(error),
    };
    let record = Record {
        sequence,
        event: Event {
            principal,
            role,
            action,
            target,
            target_len,
            time_ns,
            details,
            details_len,
        },
        previous,
        digest,
    };
    if encode_v2(&record)? != bytes {
        return Err(AuditError::InvalidChain);
    }
    Ok(record)
}

/// Whether `digest` is the hash of the V2 record `bytes`: of all before the digest and the closing
/// length.
fn hashes_to(bytes: &[u8], digest: &[u8; 32]) -> bool {
    let hashed = bytes.len().checked_sub(32 + 4);
    hashed.and_then(|end| bytes.get(..end)).map(sha256) == Some(*digest)
}

fn decode_role(code: u8) -> Result<Role, AuditError> {
    match code {
        1 => Ok(Role::Monitor),
        2 => Ok(Role::Operate),
        3 => Ok(Role::Configure),
        _ => Err(AuditError::InvalidChain),
    }
}

fn decode_action(code: u8) -> Result<Action, AuditError> {
    Ok(match code {
        1 => Action::Verify,
        2 => Action::MigrationFlip,
        3 => Action::MigrationRollback,
        4 => Action::AdaptationIssue,
        5 => Action::Certification,
        6 => Action::QuarantineRelease,
        7 => Action::VulnerabilityIntake,
        8 => Action::VulnerabilityDisposition,
        9 => Action::RunwayAssignment,
        10 => Action::AlertAcknowledge,
        11 => Action::ControllerEntry,
        12 => Action::ChainGap,
        13 => Action::SessionChange,
        14 => Action::OfflineTool,
        _ => return Err(AuditError::InvalidChain),
    })
}

pub(super) fn checkpoint(record: &Record) -> Checkpoint {
    Checkpoint {
        count: record.sequence,
        tail: record.digest,
    }
}

pub(super) fn encode(record: &Record, out: &mut [u8; RECORD_BYTES]) -> Result<(), AuditError> {
    let expected = chain_in(
        Format::V1,
        Checkpoint {
            count: record
                .sequence
                .checked_sub(1)
                .ok_or(AuditError::InvalidChain)?,
            tail: record.previous,
        },
        record.event,
    )?;
    if expected.sequence != record.sequence || expected.digest != record.digest {
        return Err(AuditError::InvalidChain);
    }
    encode_without_hash(record, out)?;
    let start = RECORD_BYTES
        .checked_sub(32)
        .ok_or(AuditError::InvalidChain)?;
    out.get_mut(start..RECORD_BYTES)
        .ok_or(AuditError::InvalidChain)?
        .copy_from_slice(&record.digest);
    Ok(())
}

pub(super) fn decode(bytes: &[u8; RECORD_BYTES]) -> Result<Record, AuditError> {
    if bytes.get(..DOMAIN.len()) != Some(DOMAIN) {
        return Err(AuditError::InvalidChain);
    }
    let mut pos = DOMAIN.len();
    let version = read_u8(bytes, &mut pos)?;
    if version != 1 {
        return Err(AuditError::InvalidChain);
    }
    let sequence = read_u64(bytes, &mut pos)?;
    let time_ns = read_u64(bytes, &mut pos)?;
    let principal = read_u64(bytes, &mut pos)?;
    let role = decode_role(read_u8(bytes, &mut pos)?)?;
    let action = decode_action(read_u8(bytes, &mut pos)?)?;
    let target_len = read_u8(bytes, &mut pos)?;
    let mut target = [0; TARGET_CAPACITY];
    take(bytes, &mut pos, &mut target)?;
    let details_len = read_u16(bytes, &mut pos)?;
    let mut details = [0; DETAILS_CAPACITY];
    take(bytes, &mut pos, &mut details)?;
    let mut previous = [0; 32];
    take(bytes, &mut pos, &mut previous)?;
    let mut digest = [0; 32];
    take(bytes, &mut pos, &mut digest)?;
    let record = Record {
        sequence,
        event: Event {
            principal,
            role,
            action,
            target,
            target_len,
            time_ns,
            details,
            details_len,
        },
        previous,
        digest,
    };
    let mut canonical = [0; RECORD_BYTES];
    encode(&record, &mut canonical)?;
    if canonical != *bytes {
        return Err(AuditError::InvalidChain);
    }
    Ok(record)
}

fn encode_without_hash(record: &Record, out: &mut [u8; RECORD_BYTES]) -> Result<(), AuditError> {
    validate_event(&record.event)?;
    let mut pos = 0;
    put_slice(out, &mut pos, DOMAIN)?;
    put_u8(out, &mut pos, 1)?;
    put_u64(out, &mut pos, record.sequence)?;
    put_u64(out, &mut pos, record.event.time_ns)?;
    put_u64(out, &mut pos, record.event.principal)?;
    put_u8(out, &mut pos, record.event.role as u8)?;
    put_u8(out, &mut pos, record.event.action as u8)?;
    put_u8(out, &mut pos, record.event.target_len)?;
    put(out, &mut pos, &record.event.target)?;
    put_u16(out, &mut pos, record.event.details_len)?;
    put(out, &mut pos, &record.event.details)?;
    put(out, &mut pos, &record.previous)?;
    put(out, &mut pos, &[0; 32])?;
    Ok(())
}

fn take<const N: usize>(src: &[u8], pos: &mut usize, out: &mut [u8; N]) -> Result<(), AuditError> {
    let end = pos.checked_add(N).ok_or(AuditError::InvalidChain)?;
    out.copy_from_slice(src.get(*pos..end).ok_or(AuditError::InvalidChain)?);
    *pos = end;
    Ok(())
}
fn read_u8(src: &[u8], pos: &mut usize) -> Result<u8, AuditError> {
    let mut b = [0];
    take(src, pos, &mut b)?;
    Ok(b[0])
}
fn read_u16(src: &[u8], pos: &mut usize) -> Result<u16, AuditError> {
    let mut b = [0; 2];
    take(src, pos, &mut b)?;
    Ok(u16::from_le_bytes(b))
}
fn read_u64(src: &[u8], pos: &mut usize) -> Result<u64, AuditError> {
    let mut b = [0; 8];
    take(src, pos, &mut b)?;
    Ok(u64::from_le_bytes(b))
}
fn put<const N: usize>(out: &mut [u8], pos: &mut usize, bytes: &[u8; N]) -> Result<(), AuditError> {
    let end = pos.checked_add(N).ok_or(AuditError::InvalidChain)?;
    out.get_mut(*pos..end)
        .ok_or(AuditError::InvalidChain)?
        .copy_from_slice(bytes);
    *pos = end;
    Ok(())
}
fn put_slice(out: &mut [u8], pos: &mut usize, bytes: &[u8]) -> Result<(), AuditError> {
    let end = pos
        .checked_add(bytes.len())
        .ok_or(AuditError::InvalidChain)?;
    out.get_mut(*pos..end)
        .ok_or(AuditError::InvalidChain)?
        .copy_from_slice(bytes);
    *pos = end;
    Ok(())
}
fn put_u8(out: &mut [u8], pos: &mut usize, value: u8) -> Result<(), AuditError> {
    put(out, pos, &[value])
}
fn put_u16(out: &mut [u8], pos: &mut usize, value: u16) -> Result<(), AuditError> {
    put(out, pos, &u16::to_le_bytes(value))
}
fn put_u64(out: &mut [u8], pos: &mut usize, value: u64) -> Result<(), AuditError> {
    put(out, pos, &u64::to_le_bytes(value))
}

#[cfg(test)]
mod tests {
    // Test fixtures index and unwrap freely; a wrong index fails the test.
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use oa_audit_core::{details, genesis, target};

    fn event(target_text: &[u8], details_bytes: &[u8]) -> Event {
        let (target, target_len) = target(target_text).unwrap();
        let (details, details_len) = details(details_bytes).unwrap();
        Event {
            principal: 7,
            role: Role::Operate,
            action: Action::ControllerEntry,
            target,
            target_len,
            time_ns: 99,
            details,
            details_len,
        }
    }

    fn encoded(event: Event) -> (Record, Vec<u8>) {
        let record = chain_in(Format::V2, genesis(), event).unwrap();
        let bytes = encode_v2(&record).unwrap();
        (record, bytes)
    }

    // The hash input is every byte before the digest field, lengths included, and the closing
    // length is the size of the whole record.
    fn assert_layout(record: &Record, bytes: &[u8]) {
        let total = bytes.len();
        assert_eq!(
            total,
            V2_HEAD_BYTES
                + usize::from(record.event.target_len)
                + 2
                + usize::from(record.event.details_len)
                + V2_TAIL_BYTES
        );
        assert_eq!(&bytes[total - 4..], &(total as u32).to_le_bytes());
        assert_eq!(&bytes[total - 36..total - 4], &record.digest);
        assert_eq!(sha256(&bytes[..total - 36]), record.digest);
        assert_eq!(decode_v2(bytes).unwrap(), *record);
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn a_record_with_empty_details_is_the_shortest_and_round_trips() {
        // An event needs a target of at least one byte, so the shortest record is V2_MIN_BYTES + 1.
        assert!(target(b"").is_err());
        let (record, bytes) = encoded(event(b"x", b""));
        assert_eq!(bytes.len(), V2_MIN_BYTES + 1);
        assert_layout(&record, &bytes);
        let (record, bytes) = encoded(event(b"svc-1", b""));
        assert_eq!(bytes.len(), V2_MIN_BYTES + 5);
        assert_layout(&record, &bytes);
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn a_record_with_the_longest_details_and_target_is_the_longest_and_round_trips() {
        let target_text = vec![b'a'; TARGET_CAPACITY];
        let (record, bytes) = encoded(event(&target_text, &vec![b'd'; DETAILS_CAPACITY]));
        assert_eq!(bytes.len(), V2_MAX_BYTES);
        assert_layout(&record, &bytes);
        // One more byte of details is not an event.
        assert!(details(&vec![b'd'; DETAILS_CAPACITY + 1]).is_err());
    }

    // A record cut inside a length field, or with a length field changed, is refused: the lengths
    // are inside the hashed bytes and the closing length must equal the size.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_truncated_or_altered_length_field_is_refused() {
        let (_, bytes) = encoded(event(b"svc-1", b"approved"));
        let details_len_at = V2_HEAD_BYTES + 5;
        // Cut anywhere from the middle of the details length to the end: never decodes.
        for end in [
            details_len_at,
            details_len_at + 1,
            bytes.len() - 5,
            bytes.len() - 4,
            bytes.len() - 3,
            bytes.len() - 1,
        ] {
            assert!(decode_v2(&bytes[..end]).is_err(), "cut at {end}");
        }
        // The details length changed by one either way: the bytes no longer fit or hash.
        for delta in [1i32, -1] {
            let mut altered = bytes.clone();
            let length = i32::from(u16::from_le_bytes([
                altered[details_len_at],
                altered[details_len_at + 1],
            ])) + delta;
            altered[details_len_at..details_len_at + 2]
                .copy_from_slice(&(length as u16).to_le_bytes());
            assert!(decode_v2(&altered).is_err(), "details length {delta:+}");
        }
        // The target length changed by one.
        let mut altered = bytes.clone();
        altered[V2_HEAD_BYTES - 1] += 1;
        assert!(decode_v2(&altered).is_err());
        // The closing length changed.
        let mut altered = bytes.clone();
        let last = altered.len() - 4;
        altered[last] ^= 1;
        assert!(decode_v2(&altered).is_err());
        // Bytes after the record are not part of it.
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(decode_v2(&longer).is_err());
    }

    // A V1 and a V2 record of one event do not share a digest: the domain is part of what is hashed.
    // REQ: OA-AUDIT-004
    #[test]
    fn the_two_layouts_hash_to_different_digests() {
        let event = event(b"svc-1", b"approved");
        let v1 = chain_in(Format::V1, genesis(), event).unwrap();
        let v2 = chain_in(Format::V2, genesis(), event).unwrap();
        assert_ne!(v1.digest, v2.digest);
    }
}
