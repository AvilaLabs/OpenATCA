//! A chain that a crash in the middle of an append left cut short in its last record.
use super::{
    file_format, open_directory, open_log_append_at, open_log_read, read_record, LogError, Verified,
};
use crate::encoding::{chain_in, checkpoint, Format, DOMAIN_V2};
use oa_audit_core::{AuditError, Record};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// What a chain file holds: the whole records, each verified, and the bytes of a last one cut short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChainEnd {
    pub verified: Verified,
    pub torn_bytes: u64,
}

/// What a chain's torn tail was cut to: the records that stay, the bytes that went, and the file
/// beside the chain that keeps them (`None` when nothing was cut).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TornTail {
    pub verified: Verified,
    pub cut_bytes: u64,
    pub kept: Option<PathBuf>,
}

/// The files that may keep what was cut from one chain. Each holds one cut; past the last the chain
/// is left as it is.
const MAX_KEPT: u32 = 99;

/// Reads the chain at `path` from its first record to its end and changes nothing. A record that is
/// whole and does not verify is an error, wherever it is, as is a file that is no chain.
pub fn chain_end(path: &Path) -> Result<ChainEnd, LogError> {
    whole_records(path, &mut |_| {})
}

/// As [`chain_end`], giving `visitor` each whole record in turn.
pub fn whole_records(path: &Path, visitor: &mut impl FnMut(&Record)) -> Result<ChainEnd, LogError> {
    walk(&mut open_log_read(path)?, visitor).map(|(end, _)| end)
}

/// Recovers a chain after a crash in the middle of an append: a last record the file ends in the
/// middle of is written to a new file beside the chain (`<chain>.torn`, or `.torn.2` and on when that
/// one holds another cut), synced, and then cut off. Nothing else is cut. A record that is whole and
/// does not verify, a chain that breaks before its end, or a file that is not a chain is an error and
/// the file is left as it is: a forgery is never made to look like a crash. The checkpoint returned
/// is the one to go on from.
pub fn cut_torn_tail(path: &Path) -> Result<TornTail, LogError> {
    let (mut file, directory) = open_locked(path)?;
    let (end, tail) = walk(&mut file, &mut |_| {})?;
    let kept = if tail.is_empty() {
        None
    } else {
        let kept = keep(path, &directory, &tail)?;
        file.set_len(end.verified.bytes)
            .and_then(|()| file.sync_all())?;
        Some(kept)
    };
    Ok(TornTail {
        verified: end.verified,
        cut_bytes: end.torn_bytes,
        kept,
    })
}

/// Adds `records`, the bytes of whole records another chain has behind the same position, to the chain
/// at `path`, which must be `length` bytes long. They are on disk when this returns. A chain of another
/// length is left as it is.
pub fn extend(path: &Path, length: u64, records: &[u8]) -> io::Result<()> {
    let (mut file, directory) = open_locked(path)?;
    if file.metadata()?.len() != length {
        return Err(io::Error::other("the chain is not of the length given"));
    }
    file.write_all(records)?;
    file.sync_all()?;
    directory.sync_all()
}

/// The chain at `path` open to append, with its lock held, and its directory.
fn open_locked(path: &Path) -> io::Result<(File, File)> {
    let parent = path
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let directory = open_directory(parent)?;
    let file = open_log_append_at(path, &directory)?;
    match file.try_lock() {
        Ok(()) => Ok((file, directory)),
        Err(std::fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "audit log is locked",
        )),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// The whole records of the chain in `file`, and the bytes of the one it ends in the middle of.
fn walk(
    file: &mut File,
    visitor: &mut impl FnMut(&Record),
) -> Result<(ChainEnd, Vec<u8>), LogError> {
    let mut at = Verified::genesis();
    let whole = match file_format(file) {
        Ok(None) => true,
        Ok(Some(Format::V1)) => return Err(LogError::LegacyFormat),
        Ok(Some(Format::V2)) => {
            file.seek(SeekFrom::Start(0))?;
            walk_records(file, &mut at, visitor)?
        }
        // Fewer bytes than a chain begins with.
        Err(LogError::IncompleteRecord { .. }) => false,
        Err(other) => return Err(other),
    };
    let mut tail = Vec::new();
    if !whole {
        // Less than one record: the longest there can be is what was being read.
        file.seek(SeekFrom::Start(at.bytes))?;
        file.read_to_end(&mut tail)?;
        let sequence = at.checkpoint.count.saturating_add(1);
        if !is_cut_short(&tail, sequence) {
            return Err(LogError::BrokenRecord {
                sequence,
                error: AuditError::InvalidChain,
            });
        }
    }
    let end = ChainEnd {
        verified: at,
        torn_bytes: tail.len() as u64,
    };
    Ok((end, tail))
}

/// Moves `at` over the whole records of `file`. `false` when the file ends inside the next one.
fn walk_records(
    file: &mut File,
    at: &mut Verified,
    visitor: &mut impl FnMut(&Record),
) -> Result<bool, LogError> {
    loop {
        let sequence = at.checkpoint.count.saturating_add(1);
        let (record, length) = match read_record(file, Format::V2, sequence) {
            Ok(Some(found)) => found,
            Ok(None) => return Ok(true),
            Err(LogError::IncompleteRecord { .. }) => return Ok(false),
            Err(other) => return Err(other),
        };
        let broken = |error| LogError::BrokenRecord { sequence, error };
        let next = chain_in(Format::V2, at.checkpoint, record.event).map_err(broken)?;
        // The digest covers the record's number and the digest before it, and decoding has shown
        // that it is that of the record's own bytes: the two are equal only in this place.
        if record.digest != next.digest {
            return Err(broken(AuditError::InvalidChain));
        }
        visitor(&record);
        at.checkpoint = checkpoint(&record);
        at.bytes = at.bytes.saturating_add(length);
    }
}

/// Whether `tail`, which ends before its own length fields say, is the beginning of record `sequence`
/// and no more. A changed length field makes a whole record read as one that ends too soon: such a
/// tail closes with its own length, or has the beginning of the next record in it.
fn is_cut_short(tail: &[u8], sequence: u64) -> bool {
    let mut head = DOMAIN_V2.to_vec();
    head.push(2);
    head.extend_from_slice(&sequence.to_le_bytes());
    let begins = tail.iter().zip(&head).all(|(byte, want)| byte == want);
    let closes = tail
        .last_chunk::<4>()
        .is_some_and(|closing| u32::from_le_bytes(*closing) as usize == tail.len());
    let mut after = tail.windows(DOMAIN_V2.len()).skip(1);
    begins && !closes && !after.any(|bytes| bytes == DOMAIN_V2)
}

/// Puts `tail` in a file of its own beside the chain at `path`, on disk when this returns. A file
/// that holds these bytes already, from a cut that was itself cut off, is that file.
fn keep(path: &Path, directory: &File, tail: &[u8]) -> io::Result<PathBuf> {
    for n in 1..=MAX_KEPT {
        let mut name = path.as_os_str().to_owned();
        name.push(".torn");
        if n > 1 {
            name.push(format!(".{n}"));
        }
        let name = PathBuf::from(name);
        let mut file = open_log_append_at(&name, directory)?;
        let mut held = Vec::new();
        file.read_to_end(&mut held)?;
        if held.is_empty() {
            file.write_all(tail)?;
        } else if held != tail {
            continue;
        }
        file.sync_all()?;
        directory.sync_all()?;
        return Ok(name);
    }
    Err(io::Error::other("no name is left for the bytes cut off"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::shell::append;
    use oa_audit_core::{details, target, Action, Event, Role};

    // Derivation: a chain cut back to its first record and given the bytes of its second is the chain it
    // was, byte for byte. A length that is not the file's is another chain's, and the file is not touched.
    // REQ: OA-REG-116
    #[test]
    fn a_chain_takes_the_records_another_has_behind_it_and_only_at_its_own_length() {
        let path = std::env::temp_dir().join(format!("oa-audit-extend-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (target, target_len) = target(b"svc-1").unwrap();
        let (details, details_len) = details(b"approved").unwrap();
        let event = Event {
            principal: 4,
            role: Role::Configure,
            action: Action::Verify,
            target,
            target_len,
            time_ns: 99,
            details,
            details_len,
        };
        let first = append(&path, Verified::genesis().checkpoint, event).unwrap();
        let one = std::fs::read(&path).unwrap();
        append(&path, first, event).unwrap();
        let two = std::fs::read(&path).unwrap();
        std::fs::write(&path, &one).unwrap();
        let length = one.len() as u64;
        extend(&path, length + 1, &two[one.len()..]).unwrap_err();
        assert_eq!(std::fs::read(&path).unwrap(), one);
        extend(&path, length, &two[one.len()..]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), two);
        assert_eq!(chain_end(&path).unwrap().verified.checkpoint.count, 2);
        let _ = std::fs::remove_file(&path);
    }
}
