//! Durable file operations. One variable-length record (V2) is appended per action; V1 files, whose
//! records are fixed width, are verified and read as they were and never appended to.
pub mod refusals;
pub mod watch;
pub use crate::encoding::MAX_RECORDS;
use crate::encoding::{
    chain_in, checkpoint, decode, decode_v2, encode_v2, Format, DOMAIN as DOMAIN_V1, DOMAIN_V2,
    RECORD_BYTES, V2_HEAD_BYTES, V2_MAX_BYTES, V2_MIN_BYTES, V2_TAIL_BYTES,
};
use oa_audit_core::{
    parse_principal_registry, receipt_claim, validate_event, AuditError, AuditReceipt, Checkpoint,
    Digest, Event, PrincipalRegistry, Record, RegistryError, MAX_PRINCIPAL_REGISTRY_BYTES,
};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum LogError {
    Io(io::Error),
    Audit(AuditError),
    BrokenRecord {
        sequence: u64,
        error: AuditError,
    },
    CheckpointMismatch,
    Truncated {
        sequence: u64,
    },
    IncompleteRecord {
        sequence: u64,
    },
    /// The log is not the length the last append of this session left it at: records were
    /// removed or inserted, or the file was replaced. A break, never a gap.
    LengthChanged {
        expected: u64,
        found: u64,
    },
    /// The file is a V1 chain, which is read and verified but never appended to.
    LegacyFormat,
}

#[derive(Debug)]
pub enum CommitError<E> {
    Audit(LogError),
    Action(E),
}

#[derive(Debug)]
pub enum RegistryLoadError {
    Io(io::Error),
    TooLarge,
    DescriptorChanged,
    DigestMismatch,
    InvalidRegistry(RegistryError),
}

impl std::fmt::Display for RegistryLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "principal registry I/O failed: {error}"),
            Self::TooLarge => write!(f, "principal registry exceeds its byte limit"),
            Self::DescriptorChanged => write!(f, "principal registry changed while being read"),
            Self::DigestMismatch => {
                write!(f, "principal registry does not match its pinned digest")
            }
            Self::InvalidRegistry(error) => write!(f, "principal registry is invalid: {error:?}"),
        }
    }
}

impl std::error::Error for RegistryLoadError {}

/// Load a bounded local principal registry from a production-guarded regular file.
///
/// `expected_digest` must come from an independent trusted configuration/pin. It is never read
/// from the registry bytes themselves. The same opened descriptor is size-checked, read, and
/// checked again before its exact bytes are hashed and parsed.
pub fn load_principal_registry(
    path: &Path,
    expected_digest: Digest,
) -> Result<PrincipalRegistry, RegistryLoadError> {
    let (mut file, _) = oa_sealed::Sealed::production()
        .open_regular(path)
        .map_err(RegistryLoadError::Io)?;
    let before = file.metadata().map_err(RegistryLoadError::Io)?;
    let len = usize::try_from(before.len()).map_err(|_| RegistryLoadError::TooLarge)?;
    if len > MAX_PRINCIPAL_REGISTRY_BYTES {
        return Err(RegistryLoadError::TooLarge);
    }

    let mut bytes = [0_u8; MAX_PRINCIPAL_REGISTRY_BYTES];
    let input = bytes.get_mut(..len).ok_or(RegistryLoadError::TooLarge)?;
    file.read_exact(input).map_err(RegistryLoadError::Io)?;
    let mut extra = [0_u8; 1];
    if file.read(&mut extra).map_err(RegistryLoadError::Io)? != 0
        || file.metadata().map_err(RegistryLoadError::Io)?.len() != before.len()
    {
        return Err(RegistryLoadError::DescriptorChanged);
    }
    let exact_bytes = bytes.get(..len).ok_or(RegistryLoadError::TooLarge)?;
    let actual_digest = oa_sha256::core::sha256::sha256(exact_bytes);
    if actual_digest != expected_digest {
        return Err(RegistryLoadError::DigestMismatch);
    }
    parse_principal_registry(exact_bytes).map_err(RegistryLoadError::InvalidRegistry)
}

impl From<io::Error> for LogError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<AuditError> for LogError {
    fn from(value: AuditError) -> Self {
        Self::Audit(value)
    }
}

/// Verify every entry and require the supplied trusted tail/count, including for truncated logs.
pub fn verify(path: &Path, expected: Checkpoint) -> Result<Checkpoint, LogError> {
    let mut file = open_log_read(path)?;
    verify_file(&mut file, expected, &mut |_| {})
}

fn verify_file(
    file: &mut File,
    expected: Checkpoint,
    visitor: &mut impl FnMut(Record),
) -> Result<Checkpoint, LogError> {
    verify_from(file, Verified::genesis(), expected, None, visitor)
        .map(|verified| verified.checkpoint)
}

/// A verified prefix of a log: the checkpoint after its last record and the byte length it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verified {
    pub checkpoint: Checkpoint,
    pub bytes: u64,
}

impl Verified {
    pub fn genesis() -> Self {
        Self {
            checkpoint: oa_audit_core::genesis(),
            bytes: 0,
        }
    }
}

/// The layout of the file, from its first bytes; none for an empty file.
fn file_format(file: &mut File) -> Result<Option<Format>, LogError> {
    file.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 18];
    let read = read_up_to(file, &mut head)?;
    if read == 0 {
        return Ok(None);
    }
    let seen = head.get(..read).unwrap_or(&[]);
    if read == head.len() {
        if seen == DOMAIN_V1 {
            return Ok(Some(Format::V1));
        }
        if seen == DOMAIN_V2 {
            return Ok(Some(Format::V2));
        }
    } else if DOMAIN_V1.starts_with(seen) || DOMAIN_V2.starts_with(seen) {
        return Err(LogError::IncompleteRecord { sequence: 1 });
    }
    Err(LogError::BrokenRecord {
        sequence: 1,
        error: AuditError::InvalidChain,
    })
}

/// Whether the file at `path` is a V1 chain, which a session must not continue.
pub fn is_legacy_chain(path: &Path) -> Result<bool, LogError> {
    let mut file = open_log_read(path)?;
    Ok(file_format(&mut file)? == Some(Format::V1))
}

/// Whether the file at `path` holds no records at all, which is what a new chain starts from.
pub fn is_empty_chain(path: &Path) -> Result<bool, LogError> {
    let mut file = open_log_read(path)?;
    Ok(file_format(&mut file)?.is_none())
}

/// Reads into `out` until it is full or the file ends; the count read.
fn read_up_to(file: &mut File, out: &mut [u8]) -> io::Result<usize> {
    let mut read = 0usize;
    while read < out.len() {
        match file.read(out.get_mut(read..).unwrap_or(&mut []))? {
            0 => break,
            count => read = read.saturating_add(count),
        }
    }
    Ok(read)
}

/// The next record of the file in `format` and the bytes it took, or none at a clean end. A record
/// that ends early is `IncompleteRecord`; one that does not decode is `BrokenRecord`.
fn read_record(
    file: &mut File,
    format: Format,
    sequence: u64,
) -> Result<Option<(Record, u64)>, LogError> {
    let incomplete = LogError::IncompleteRecord { sequence };
    let broken = |error| LogError::BrokenRecord { sequence, error };
    match format {
        Format::V1 => {
            let mut bytes = [0u8; RECORD_BYTES];
            match read_up_to(file, &mut bytes)? {
                0 => Ok(None),
                RECORD_BYTES => {
                    let record = decode(&bytes).map_err(broken)?;
                    Ok(Some((record, RECORD_BYTES as u64)))
                }
                _ => Err(incomplete),
            }
        }
        Format::V2 => {
            let mut bytes = vec![0u8; V2_HEAD_BYTES];
            match read_up_to(file, &mut bytes)? {
                0 => return Ok(None),
                V2_HEAD_BYTES => {}
                _ => return Err(incomplete),
            }
            if bytes.get(..DOMAIN_V2.len()) != Some(DOMAIN_V2) {
                return Err(broken(AuditError::InvalidChain));
            }
            let target_len = usize::from(*bytes.last().ok_or(incomplete_error(sequence))?);
            if target_len > oa_audit_core::TARGET_CAPACITY {
                return Err(broken(AuditError::InvalidChain));
            }
            // The target and the details length, then the details and the tail.
            let more = target_len + 2;
            bytes.resize(V2_HEAD_BYTES + more, 0);
            if read_up_to(file, bytes.get_mut(V2_HEAD_BYTES..).unwrap_or(&mut []))? != more {
                return Err(incomplete);
            }
            let length_bytes: [u8; 2] = bytes
                .get(V2_HEAD_BYTES + target_len..)
                .and_then(|tail| tail.try_into().ok())
                .ok_or(incomplete_error(sequence))?;
            let details_len = usize::from(u16::from_le_bytes(length_bytes));
            if details_len > oa_audit_core::DETAILS_CAPACITY {
                return Err(broken(AuditError::InvalidChain));
            }
            let rest = details_len + V2_TAIL_BYTES;
            let have = bytes.len();
            bytes.resize(have + rest, 0);
            if read_up_to(file, bytes.get_mut(have..).unwrap_or(&mut []))? != rest {
                return Err(incomplete);
            }
            let record = decode_v2(&bytes).map_err(broken)?;
            Ok(Some((record, bytes.len() as u64)))
        }
    }
}

fn incomplete_error(sequence: u64) -> LogError {
    LogError::IncompleteRecord { sequence }
}

/// Reads the V2 record that ends at `end` in the file, found by its closing length, with the
/// length it took. None when `end` does not end in a plausible closing length; a record that is
/// whole by its length but does not decode is `BrokenRecord`.
fn read_record_ending_at(file: &mut File, end: u64) -> Result<Option<(Record, u64)>, LogError> {
    if end < V2_MIN_BYTES as u64 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(end - 4))?;
    let mut closing = [0u8; 4];
    if read_up_to(file, &mut closing)? != 4 {
        return Ok(None);
    }
    let length = u64::from(u32::from_le_bytes(closing));
    if length < V2_MIN_BYTES as u64 || length > V2_MAX_BYTES as u64 || length > end {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(end - length))?;
    let mut bytes = vec![0u8; length as usize];
    if read_up_to(file, &mut bytes)? != bytes.len() {
        return Ok(None);
    }
    // The sequence the bytes name, for the error; a record too broken to name one reports 0.
    let named = bytes
        .get(DOMAIN_V2.len() + 1..DOMAIN_V2.len() + 9)
        .and_then(|field| <[u8; 8]>::try_from(field).ok())
        .map_or(0, u64::from_le_bytes);
    decode_v2(&bytes)
        .map(|record| Some((record, length)))
        .map_err(|error| LogError::BrokenRecord {
            sequence: named,
            error,
        })
}

/// Verifies the records after `start` up to `expected`, and returns the prefix verified. The
/// record that ends `start` is read again and must carry the start's tail digest, so a resumed walk
/// refuses a log whose verified prefix has been replaced at its end; records before it are not
/// re-read (the full walk from genesis is `verify`). With `at_most` set, the walk stops after that
/// many records and returns the prefix reached, which is not yet `expected`. Both layouts (V1 and
/// V2) are verified; the layout is the file's own.
pub fn verify_from(
    file: &mut File,
    start: Verified,
    expected: Checkpoint,
    at_most: Option<u64>,
    visitor: &mut impl FnMut(Record),
) -> Result<Verified, LogError> {
    let mut actual = start.checkpoint;
    let mut offset = start.bytes;
    let Some(format) = file_format(file)? else {
        return if start.checkpoint.count > 0 {
            Err(LogError::Truncated {
                sequence: start.checkpoint.count,
            })
        } else if expected == oa_audit_core::genesis() {
            Ok(start)
        } else if expected.count > 0 {
            Err(LogError::Truncated { sequence: 1 })
        } else {
            Err(LogError::CheckpointMismatch)
        };
    };
    if start.checkpoint.count > 0 {
        let sequence = start.checkpoint.count;
        let record = match format {
            Format::V1 => {
                let record_bytes =
                    u64::try_from(RECORD_BYTES).map_err(|_| LogError::CheckpointMismatch)?;
                let anchor = offset
                    .checked_sub(record_bytes)
                    .ok_or(LogError::CheckpointMismatch)?;
                file.seek(SeekFrom::Start(anchor))?;
                let mut bytes = [0u8; RECORD_BYTES];
                file.read_exact(&mut bytes)
                    .map_err(|_| LogError::Truncated { sequence })?;
                decode(&bytes).map_err(|error| LogError::BrokenRecord { sequence, error })?
            }
            Format::V2 => {
                read_record_ending_at(file, offset)?
                    .ok_or(LogError::CheckpointMismatch)?
                    .0
            }
        };
        if record.sequence != sequence || record.digest != start.checkpoint.tail {
            return Err(LogError::CheckpointMismatch);
        }
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut walked = 0u64;
    loop {
        if at_most.is_some_and(|most| walked >= most) {
            return Ok(Verified {
                checkpoint: actual,
                bytes: offset,
            });
        }
        let sequence = actual.count.saturating_add(1);
        let Some((record, length)) = read_record(file, format, sequence)? else {
            return if actual == expected {
                Ok(Verified {
                    checkpoint: actual,
                    bytes: offset,
                })
            } else if actual.count < expected.count {
                Err(LogError::Truncated { sequence })
            } else {
                Err(LogError::CheckpointMismatch)
            };
        };
        let next = chain_in(format, actual, record.event)
            .map_err(|error| LogError::BrokenRecord { sequence, error })?;
        if record.sequence != next.sequence
            || record.previous != actual.tail
            || record.digest != next.digest
        {
            return Err(LogError::BrokenRecord {
                sequence,
                error: AuditError::InvalidChain,
            });
        }
        actual = checkpoint(&record);
        offset = offset.saturating_add(length);
        if actual.count > expected.count {
            return Err(LogError::CheckpointMismatch);
        }
        visitor(record);
        walked = walked.saturating_add(1);
    }
}

/// Durably append one validated event only when the current log matches its trusted checkpoint.
pub fn append(path: &Path, expected: Checkpoint, event: Event) -> Result<Checkpoint, LogError> {
    refuse_chain_gap(&event)?;
    let record = append_record(path, expected, event)?;
    Ok(checkpoint(&record))
}

/// Append an action and return an opaque receipt for a core commit function to consume.
pub fn append_receipt(
    path: &Path,
    expected: Checkpoint,
    event: Event,
) -> Result<(Checkpoint, AuditReceipt), LogError> {
    refuse_chain_gap(&event)?;
    let record = append_record(path, expected, event)?;
    Ok((
        checkpoint(&record),
        receipt_claim(
            record.sequence,
            record.digest,
            record.previous,
            record.event,
        ),
    ))
}

/// A `ChainGap` record states what the log lost, so only the log writes one (the resume path and
/// [`append_gap_marker`]); a caller's event of that action is refused.
fn refuse_chain_gap(event: &Event) -> Result<(), LogError> {
    if event.action == oa_audit_core::Action::ChainGap {
        return Err(LogError::Audit(AuditError::InvalidEvent));
    }
    Ok(())
}

/// Append one record after checking the log against its trusted checkpoint.
///
/// Append verifies only what it must, in constant work per call:
/// - the file length is exactly `expected.count` records, so a truncation, a partial record or an
///   extension by anyone else is refused;
/// - the last record decodes, re-hashes to its own digest and carries the checkpoint's tail
///   digest (genesis for count 0), so a replaced or altered tail is refused.
///
/// Append does NOT re-read the older records. A modified record in the middle of the log, with
/// the length and the last record intact, is accepted here and is detected by the full-chain
/// walk that `verify`, `read_records` and `oa-audit-verify` run over every record.
///
/// Only the first append (the one that creates the file) syncs the parent directory; the file
/// itself is synced on every append, so each record is durable before it is returned.
///
/// The log has no cap on its record count (row w2-66). A write that fails part way is rolled back:
/// the file is cut to the length of the checkpoint, so the next append finds the log as it was.
fn append_record(path: &Path, expected: Checkpoint, event: Event) -> Result<Record, LogError> {
    append_chain(path, expected, None, None, event).map(|(_, record, _)| record)
}

thread_local! {
    /// Whether appends on this thread leave the file's sync to the caller (see [`defer_syncs`]).
    static DEFER_SYNCS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The files appended to while deferring, each with a record written and not yet synced.
    static DEFERRED: std::cell::RefCell<Vec<File>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A sync left to the caller: runs where it is sent, and is `Ok` when the records written before
/// it are on disk.
pub type DeferredSync = Box<dyn FnOnce() -> io::Result<()> + Send + 'static>;

/// From now on, until it is turned off, an append on this thread writes its record but does not
/// sync the file: the file is handed back by [`take_deferred_syncs`] as a sync for the caller to
/// run, on another thread if it likes (row w2-66, OA-REG-078). The record's bytes, the chain and
/// the checks are those of an append that syncs; only the time of the sync differs. Until the sync
/// has run the record may be lost in a crash, and the caller must not say it is recorded before.
pub fn defer_syncs(on: bool) {
    DEFER_SYNCS.with(|flag| flag.set(on));
}

/// The syncs of the appends made on this thread since the last call, as one job that syncs every
/// file they wrote, or `None` when there were none.
pub fn take_deferred_syncs() -> Option<DeferredSync> {
    let files = DEFERRED.with(|held| std::mem::take(&mut *held.borrow_mut()));
    if files.is_empty() {
        return None;
    }
    Some(Box::new(move || {
        for file in &files {
            file.sync_all()?;
        }
        Ok(())
    }))
}

/// Keeps `file` for a deferred sync. The lock the append took is let go first: the file the sync
/// holds shares it, and would keep the log locked against the next append until the sync ran.
fn keep_for_sync(file: &File) -> io::Result<()> {
    let copy = file.try_clone()?;
    file.unlock()?;
    DEFERRED.with(|held| held.borrow_mut().push(copy));
    Ok(())
}

/// As [`append_record`], with an optional record before `event` written in the same append: the
/// pair is verified, written and synced as one, and rolled back together.
///
/// With `expected_len` the log must be exactly that many bytes (what this session's last append
/// left); the new length is returned with the records.
fn append_chain(
    path: &Path,
    expected: Checkpoint,
    expected_len: Option<u64>,
    first: Option<Event>,
    event: Event,
) -> Result<(Option<Record>, Record, u64), LogError> {
    // Refuse invalid principals/roles/actions before opening or creating any filesystem entry.
    if let Some(first) = &first {
        validate_event(first)?;
    }
    validate_event(&event)?;
    let mut made = None;
    let new_len = append_built(
        path,
        expected,
        expected_len,
        &mut |bytes| {
            let first = match first {
                Some(first) => Some(chain_onto(expected, first, bytes)?),
                None => None,
            };
            let at = first.as_ref().map_or(expected, checkpoint);
            made = Some((first, chain_onto(at, event, bytes)?));
            Ok(())
        },
        &|| {},
    )?;
    let (first, record) = made.ok_or(LogError::CheckpointMismatch)?;
    Ok((first, record, new_len))
}

/// Chains `event` onto `at` and adds the record's bytes to `bytes`.
fn chain_onto(at: Checkpoint, event: Event, bytes: &mut Vec<u8>) -> Result<Record, LogError> {
    let record = chain_in(Format::V2, at, event)?;
    let one = encode_v2(&record).map_err(|error| io::Error::other(format!("{error:?}")))?;
    bytes.extend_from_slice(&one);
    Ok(record)
}

/// Appends the bytes `build` makes, one record or several, as one write and one sync: the log is
/// checked against `expected` first, `build` is called with the log locked and its tail verified,
/// and a failure rolls all of them back. The events were validated by the caller. `call` is run
/// before each call on the disk that may wait for it. Returns the log's new length.
fn append_built(
    path: &Path,
    expected: Checkpoint,
    expected_len: Option<u64>,
    build: &mut dyn FnMut(&mut Vec<u8>) -> Result<(), LogError>,
    call: &dyn Fn(),
) -> Result<u64, LogError> {
    let parent = path
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let poison_key = poison_key_of(path, parent);
    if is_poisoned(&poison_key) {
        return Err(io::Error::other(POISONED_TEXT).into());
    }
    call();
    let directory = open_directory(parent)?;
    let mut file = open_log_append_at(path, &directory)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "audit log is locked").into());
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let want = verify_tail(&mut file, expected)?;
    // A genesis append starts a chain: the file is empty or missing (verify_tail), whatever length
    // an earlier chain at the path left.
    if let Some(remembered) = expected_len.filter(|_| expected.count != 0) {
        if remembered != want {
            return Err(LogError::LengthChanged {
                expected: remembered,
                found: want,
            });
        }
    }
    let mut bytes = Vec::new();
    build(&mut bytes)?;
    // The directory entry is made durable before any record is written: a failure here leaves
    // the log empty, as it was, and there is nothing to roll back.
    if creates_directory_entry(expected) {
        #[cfg(test)]
        if tests::DIRECTORY_SYNC_FAILS.with(std::cell::Cell::get) {
            return Err(io::Error::other("directory sync refused by the test").into());
        }
        call();
        directory.sync_all()?;
    }
    // The records go down in one write, so a crash leaves whole records from the first of them on
    // but never an entry without the marker ahead of it.
    write_rolling_back(&mut file, want, &poison_key, call, &mut |file| {
        #[cfg(test)]
        if tests::WRITE_FAILS.with(std::cell::Cell::get) {
            file.write_all(bytes.get(..10).unwrap_or(&[]))?;
            return Err(io::Error::other("write refused by the test"));
        }
        call();
        file.write_all(&bytes)?;
        call();
        #[cfg(feature = "test-hooks")]
        test_hooks::reach(&poison_key, test_hooks::Point::AfterWrite)?;
        if DEFER_SYNCS.with(std::cell::Cell::get) {
            // A file that cannot be kept is synced now, as an append does without deferral.
            return keep_for_sync(file).or_else(|_| file.sync_all());
        }
        file.sync_all()
    })
    .map_err(|failure| {
        if failure.cut_failed {
            poison(&poison_key);
        }
        LogError::Io(failure.error)
    })?;
    Ok(want.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX)))
}

/// The write of an append failed: the error, and whether the cut that should have restored the
/// log to its checkpoint failed too, which leaves a partial or extra record in the file.
struct WriteFailure {
    error: io::Error,
    cut_failed: bool,
}

/// Runs `write` on the log; when it fails, cuts the file back to `want` bytes (the checkpoint's
/// length) so a partly written record cannot stand in the way of the next append. The error of the
/// write is the one returned; a cut that failed is reported with it.
fn write_rolling_back(
    file: &mut File,
    want: u64,
    key: &Path,
    call: &dyn Fn(),
    write: &mut dyn FnMut(&mut File) -> io::Result<()>,
) -> Result<(), WriteFailure> {
    let _ = key;
    write_rolling_back_with(file, want, write, &mut |file, want| {
        #[cfg(test)]
        if tests::CUT_FAILS.with(std::cell::Cell::get) {
            return Err(io::Error::other("cut refused by the test"));
        }
        call();
        #[cfg(feature = "test-hooks")]
        test_hooks::reach(key, test_hooks::Point::Cut)?;
        file.set_len(want)?;
        call();
        file.sync_all()
    })
}

fn write_rolling_back_with(
    file: &mut File,
    want: u64,
    write: &mut dyn FnMut(&mut File) -> io::Result<()>,
    cut: &mut dyn FnMut(&mut File, u64) -> io::Result<()>,
) -> Result<(), WriteFailure> {
    match write(file) {
        Ok(()) => Ok(()),
        Err(error) => Err(WriteFailure {
            error,
            cut_failed: cut(file, want).is_err(),
        }),
    }
}

/// Hooks a test of the layer above sets on the file calls of an append, by the log's key: the
/// point between the write and the sync (where a call that hangs holds the file's lock with the
/// record not known to be durable) and the cut that rolls a failed append back. A hook that returns
/// an error makes that call fail; one that waits makes it hang. Compiled in only with the feature
/// `test-hooks`, which no product build enables.
#[cfg(feature = "test-hooks")]
pub mod test_hooks {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// The file call a hook is reached at.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Point {
        /// After the record is written and before it is synced.
        AfterWrite,
        /// Before the cut that rolls a failed append back.
        Cut,
    }

    /// What a hook does at a point.
    pub type Hook = Arc<dyn Fn(Point) -> io::Result<()> + Send + Sync>;

    static ARMED: AtomicBool = AtomicBool::new(false);
    static HOOKS: Mutex<Vec<(PathBuf, Hook)>> = Mutex::new(Vec::new());

    fn key_of(path: &Path) -> PathBuf {
        let parent = path
            .parent()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        super::poison_key_of(path, parent)
    }

    /// Sets the hook for the log at `path`, replacing the one it had.
    pub fn set(path: &Path, hook: Hook) {
        let key = key_of(path);
        let mut hooks = HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        hooks.retain(|(known, _)| *known != key);
        hooks.push((key, hook));
        ARMED.store(true, Ordering::Release);
    }

    /// Removes the hook of the log at `path`.
    pub fn clear(path: &Path) {
        let key = key_of(path);
        HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(known, _)| *known != key);
    }

    pub(super) fn reach(key: &Path, point: Point) -> io::Result<()> {
        if !ARMED.load(Ordering::Acquire) {
            return Ok(());
        }
        let hook = HOOKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, hook)| Arc::clone(hook));
        match hook {
            Some(hook) => hook(point),
            None => Ok(()),
        }
    }
}

/// Logs whose rollback failed in this process, by canonical path. A log in this state holds a
/// partial or extra record and every later append would fail on it, so the process refuses them
/// with the cause until the log is repaired and the process started again.
static POISONED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// What an append to a poisoned log is refused with.
const POISONED_TEXT: &str =
    "audit chain stopped; a failed write could not be rolled back; REPORT TO TECHNICIAN";

fn poison_key_of(path: &Path, directory: &Path) -> PathBuf {
    let parent = directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf());
    parent.join(path.file_name().unwrap_or_default())
}

fn poison(key: &Path) {
    let mut poisoned = POISONED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !poisoned.iter().any(|known| known == key) {
        poisoned.push(key.to_path_buf());
    }
}

fn is_poisoned(key: &Path) -> bool {
    POISONED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|known| known == key)
}

/// Entries the log could not record, kept by the caller beside the chain's position: how many,
/// and the times of the first and last. While `lost` is not zero the chain is in alarm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gap {
    lost: u64,
    first_ns: u64,
    last_ns: u64,
    /// The byte length the log had when the last append through this account left it, which the
    /// next append requires: a log of any other length was changed by someone else.
    length: Option<u64>,
}

impl Gap {
    /// The entries lost.
    pub const fn lost(&self) -> u64 {
        self.lost
    }

    /// The time of the first entry lost.
    pub const fn first_ns(&self) -> u64 {
        self.first_ns
    }

    /// The time of the last entry lost.
    pub const fn last_ns(&self) -> u64 {
        self.last_ns
    }

    /// Counts an entry at `time_ns` that could not be recorded. Only the log's own failure path
    /// does this, so a gap on the chain always stands for entries it really lost.
    fn lose(&mut self, time_ns: u64) {
        if self.lost == 0 {
            self.first_ns = time_ns;
        }
        self.lost = self.lost.saturating_add(1);
        self.last_ns = time_ns;
    }

    /// Counts `count` entries that were never handed to the log, the first at `first_ns` and the
    /// last at `last_ns`: a caller that had no room to hold them says so here, and the next entry
    /// the log takes is preceded by the marker, as for entries the log itself failed to write. A
    /// replay that skips an entry the live log lost counts it the same way, so both write the
    /// same marker.
    pub fn account_lost(&mut self, count: u64, first_ns: u64, last_ns: u64) {
        if count == 0 {
            return;
        }
        if self.lost == 0 {
            self.first_ns = first_ns;
        }
        self.lost = self.lost.saturating_add(count);
        self.last_ns = last_ns;
    }

    /// The length the log was left at by the last append through this account, once there is one.
    pub const fn length(&self) -> Option<u64> {
        self.length
    }

    /// The account of a log a restart found `length` bytes long at the last record it takes as its
    /// own: nothing is lost since, and the next append requires that length.
    pub fn resumed_at(length: u64) -> Self {
        Self {
            length: Some(length),
            ..Self::default()
        }
    }

    /// Closes the gap, keeping the length.
    fn close(&mut self) {
        *self = Self {
            length: self.length,
            ..Self::default()
        };
    }

    /// Whether the chain is missing entries it has not yet recorded the gap of.
    pub fn alarm(&self) -> bool {
        self.lost > 0
    }
}

/// The record that closes a gap, written before the first entry the log takes again: it carries
/// the count of entries lost and the times of the first and last, and the time of the resumption.
fn gap_event(gap: Gap, next: &Event) -> Result<Event, AuditError> {
    let text = format!(
        "CHAIN-GAP-V1\nlost\t{}\nfirst_ns\t{}\nlast_ns\t{}\nresumed_ns\t{}\n",
        gap.lost, gap.first_ns, gap.last_ns, next.time_ns
    );
    let (target, target_len) = oa_audit_core::target(b"CHAIN-GAP")?;
    let (details, details_len) = oa_audit_core::details(text.as_bytes())?;
    Ok(Event {
        principal: next.principal,
        role: next.role,
        action: oa_audit_core::Action::ChainGap,
        target,
        target_len,
        time_ns: next.time_ns,
        details,
        details_len,
    })
}

/// As [`append_receipt`], keeping the account of entries the log could not record. A write or I/O
/// failure counts the entry in `gap` and is returned; the entry is not recorded and the caller
/// must not apply it, as for any append error. When the log takes an entry again with entries
/// lost, a `ChainGap` record with the count and the times is written ahead of it in the same
/// append, and `gap` is cleared. A refusal that is not an I/O failure (a changed log, a broken
/// tail, an invalid event) is not a gap: it is returned as it is, `gap` unchanged, because the
/// chain cannot be resumed past it.
pub fn append_receipt_resuming(
    path: &Path,
    expected: Checkpoint,
    event: Event,
    gap: &mut Gap,
) -> Result<(Checkpoint, AuditReceipt), LogError> {
    refuse_chain_gap(&event)?;
    let marker = if gap.alarm() {
        Some(gap_event(*gap, &event)?)
    } else {
        None
    };
    match append_chain(path, expected, gap.length, marker, event) {
        Ok((_, record, new_len)) => {
            gap.close();
            gap.length = Some(new_len);
            Ok((
                checkpoint(&record),
                receipt_claim(
                    record.sequence,
                    record.digest,
                    record.previous,
                    record.event,
                ),
            ))
        }
        Err(error @ LogError::Io(_)) => {
            gap.lose(event.time_ns);
            Err(error)
        }
        Err(other) => Err(other),
    }
}

/// One entry of [`append_batch_resuming`].
pub struct BatchEntry {
    pub event: Box<Event>,
    /// Entries lost ahead of this one that were never handed to the log: how many, and the times
    /// of the first and last (see [`Gap::account_lost`]).
    pub lost: Option<(u64, u64, u64)>,
}

/// The entries of a batch, in order: called each time they are gone through.
pub type BatchEntries<'a> = dyn Fn() -> Box<dyn Iterator<Item = BatchEntry> + 'a> + 'a;

/// As [`append_receipt_resuming`] for all of `entries`, in one write and one sync: the bytes are
/// those of as many appends, and what the disk is asked is that of one.
/// Returns the position after each entry. The entries stand or fall together. A write or sync that
/// fails is rolled back and, when there is more than one entry, tried once more, so that a single
/// failed call takes no more entries than it does from entries appended one at a time; when it
/// fails again every entry is counted lost in `gap`, as each would have been. `call` is run before
/// each call on the disk that may wait, so that the caller can time one call and not the batch.
pub fn append_batch_resuming(
    path: &Path,
    expected: Checkpoint,
    entries: &BatchEntries<'_>,
    gap: &mut Gap,
    call: &dyn Fn(),
) -> Result<Vec<Checkpoint>, LogError> {
    let mut result = append_batch(path, expected, entries, *gap, call);
    if matches!(result, Err(LogError::Io(_))) && entries().nth(1).is_some() {
        result = append_batch(path, expected, entries, *gap, call);
    }
    match result {
        Ok((reached, new_len)) => {
            gap.close();
            gap.length = Some(new_len);
            Ok(reached)
        }
        Err(error) => {
            for BatchEntry { event, lost } in entries() {
                if let Some((lost, first_ns, last_ns)) = lost {
                    gap.account_lost(lost, first_ns, last_ns);
                }
                if matches!(error, LogError::Io(_)) {
                    gap.lose(event.time_ns);
                }
            }
            Err(error)
        }
    }
}

/// One try of [`append_batch_resuming`]: the position after each entry, and the log's length.
fn append_batch(
    path: &Path,
    expected: Checkpoint,
    entries: &BatchEntries<'_>,
    gap: Gap,
    call: &dyn Fn(),
) -> Result<(Vec<Checkpoint>, u64), LogError> {
    // Refuse invalid principals/roles/actions before opening or creating any filesystem entry.
    for BatchEntry { event, .. } in entries() {
        refuse_chain_gap(&event)?;
        validate_event(&event)?;
    }
    let mut reached = Vec::new();
    let new_len = append_built(
        path,
        expected,
        gap.length,
        &mut |bytes| {
            let (mut at, mut open) = (expected, gap);
            for BatchEntry { event, lost } in entries() {
                if let Some((lost, first_ns, last_ns)) = lost {
                    open.account_lost(lost, first_ns, last_ns);
                }
                if open.alarm() {
                    let marker = gap_event(open, &event)?;
                    validate_event(&marker)?;
                    at = checkpoint(&chain_onto(at, marker, bytes)?);
                    open.close();
                }
                at = checkpoint(&chain_onto(at, *event, bytes)?);
                reached.push(at);
            }
            Ok(())
        },
        call,
    )?;
    Ok((reached, new_len))
}

/// Writes the record that closes `gap` with no entry after it, for a session that ends with the
/// gap open. `like` supplies the principal, role and time the record carries (the last entry that
/// was lost). With no gap open nothing is written. A failure leaves `gap` open and is returned.
pub fn append_gap_marker(
    path: &Path,
    expected: Checkpoint,
    like: &Event,
    gap: &mut Gap,
) -> Result<Checkpoint, LogError> {
    if !gap.alarm() {
        return Ok(expected);
    }
    let marker = gap_event(*gap, like)?;
    match append_chain(path, expected, gap.length, None, marker) {
        Ok((_, record, new_len)) => {
            gap.close();
            gap.length = Some(new_len);
            Ok(checkpoint(&record))
        }
        Err(error) => Err(error),
    }
}

/// Whether an append may have created the log's directory entry, so the directory must be synced:
/// only at count 0, where the verified length is zero. A later append writes into an entry that an
/// earlier append already made durable.
fn creates_directory_entry(expected: Checkpoint) -> bool {
    expected.count == 0
}

/// Check the last record of an append descriptor against the trusted checkpoint, and return the
/// length of the file, which is where the append writes and what a failed write is cut back to.
///
/// The last record is found by its closing length. A file that ends in something that is not a
/// whole record is `IncompleteRecord`; a whole last record that does not decode is `BrokenRecord`;
/// one with an earlier sequence is `Truncated`, one with a later sequence or another digest is
/// `CheckpointMismatch`. A V1 file is `LegacyFormat`: it is never appended to.
fn verify_tail(file: &mut File, expected: Checkpoint) -> Result<u64, LogError> {
    let len = file.metadata()?.len();
    match file_format(file)? {
        None => {
            return if expected == oa_audit_core::genesis() {
                Ok(0)
            } else if expected.count > 0 {
                Err(LogError::Truncated { sequence: 1 })
            } else {
                Err(LogError::CheckpointMismatch)
            };
        }
        Some(Format::V1) => return Err(LogError::LegacyFormat),
        Some(Format::V2) => {}
    }
    let next = expected.count.saturating_add(1);
    if expected.count == 0 {
        return Err(if len < V2_MIN_BYTES as u64 {
            LogError::IncompleteRecord { sequence: 1 }
        } else {
            LogError::CheckpointMismatch
        });
    }
    let incomplete = LogError::IncompleteRecord { sequence: next };
    let broken = |error| LogError::BrokenRecord {
        sequence: expected.count,
        error,
    };
    let (record, length) = match read_record_ending_at(file, len) {
        Ok(Some(found)) => found,
        Ok(None) => return Err(incomplete),
        Err(LogError::BrokenRecord { error, .. }) => return Err(broken(error)),
        Err(other) => return Err(other),
    };
    // The record before it is read too (constant work): the last record must follow it in the
    // chain, so a record copied onto the end, or garbage that ends in a plausible length, is
    // refused here and not left for the full walk.
    let start = len - length;
    let follows = if record.sequence == 1 {
        start == 0 && record.previous == [0; 32]
    } else {
        match read_record_ending_at(file, start) {
            Ok(Some((before, _))) => {
                before.sequence.checked_add(1) == Some(record.sequence)
                    && before.digest == record.previous
            }
            Ok(None) => false,
            // The record before it names its own sequence in the error.
            Err(other) => return Err(other),
        }
    };
    if !follows {
        return Err(broken(AuditError::InvalidChain));
    }
    if record.sequence < expected.count {
        return Err(LogError::Truncated {
            sequence: record.sequence.saturating_add(1),
        });
    }
    if record.sequence > expected.count || record.digest != expected.tail {
        return Err(LogError::CheckpointMismatch);
    }
    Ok(len)
}

/// Durably write the intent before invoking a caller's commit operation. An audit error never
/// invokes `commit`; a later action error leaves the intent in the log for reconciliation.
pub fn append_before_commit<T, E>(
    path: &Path,
    expected: Checkpoint,
    event: Event,
    commit: impl FnOnce() -> Result<T, E>,
) -> Result<(Checkpoint, T), CommitError<E>> {
    let checkpoint = append(path, expected, event).map_err(CommitError::Audit)?;
    let value = commit().map_err(CommitError::Action)?;
    Ok((checkpoint, value))
}

/// Read and verify one next record, returning the first broken/truncated entry as an error.
pub fn read_records(
    path: &Path,
    expected: Checkpoint,
    visitor: &mut impl FnMut(Record),
) -> Result<Checkpoint, LogError> {
    let mut file = open_log_read(path)?;
    verify_file(&mut file, expected, visitor)
}

/// What a chain's torn tail was cut to: the records that stay and the bytes that went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TornTail {
    pub verified: Verified,
    pub cut_bytes: u64,
}

/// Recovers a chain after a crash in the middle of an append: the records that verify from the
/// first are kept, and a last record the file ends in the middle of is cut off, then the file is
/// synced. Nothing else is cut. A record that is whole and does not verify, a chain that breaks
/// before its end, or a file that is not a chain is an error and the file is left as it is: a
/// forgery is never made to look like a crash. The checkpoint returned is the one to resume from.
pub fn cut_torn_tail(path: &Path) -> Result<TornTail, LogError> {
    let parent = path
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let directory = open_directory(parent)?;
    let mut file = open_log_append_at(path, &directory)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "audit log is locked").into());
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let total = file.metadata()?.len();
    let Some(format) = file_format(&mut file)? else {
        return Ok(TornTail {
            verified: Verified::genesis(),
            cut_bytes: total,
        });
    };
    file.seek(SeekFrom::Start(0))?;
    let mut actual = oa_audit_core::genesis();
    let mut offset = 0u64;
    loop {
        let sequence = actual.count.saturating_add(1);
        match read_record(&mut file, format, sequence) {
            Ok(None) | Err(LogError::IncompleteRecord { .. }) => break,
            Err(other) => return Err(other),
            Ok(Some((record, length))) => {
                let next = chain_in(format, actual, record.event)
                    .map_err(|error| LogError::BrokenRecord { sequence, error })?;
                // A record's bytes are read against the sequence expected and carry the digest
                // of their own content, so a changed number or link is refused as it is read;
                // what is left to check is that the digest is the one this chain gives.
                if record.digest != next.digest {
                    return Err(LogError::BrokenRecord {
                        sequence,
                        error: AuditError::InvalidChain,
                    });
                }
                actual = checkpoint(&record);
                offset = offset.saturating_add(length);
            }
        }
    }
    // The file is set to the end of the last whole record, and synced; for a whole chain this is
    // the length it has.
    let cut_bytes = total.saturating_sub(offset);
    file.set_len(offset).and_then(|()| file.sync_all())?;
    Ok(TornTail {
        verified: Verified {
            checkpoint: actual,
            bytes: offset,
        },
        cut_bytes,
    })
}

fn check_seal(guard: &oa_sealed::Sealed, path: &Path) -> io::Result<()> {
    guard
        .check(path)
        .map_err(|refusal| io::Error::other(refusal.why))
}

fn open_log_read(path: &Path) -> io::Result<File> {
    let (file, _) = oa_sealed::Sealed::production().open_regular(path)?;
    Ok(file)
}

fn open_log_append_at(path: &Path, parent: &File) -> io::Result<File> {
    let guard = oa_sealed::Sealed::production();
    check_seal(guard, path)?;
    let anchored = anchored_child(
        parent,
        path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "audit log path needs a file name",
            )
        })?,
    )?;
    check_seal(guard, &anchored)?;
    // seal-allow: guarded anchored create/append; verify the same descriptor before writing.
    let mut options = OpenOptions::new();
    options.read(true).create(true).append(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(linux_o_nofollow_flag()?);
    }
    let file = options.open(&anchored)?;
    guard.verify_open(&anchored, &file)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "audit log destination is not a regular file",
        ));
    }
    Ok(file)
}

/// Returns the Linux UAPI `O_NOFOLLOW` value for the target architecture.
/// The asm-generic value is overridden by several architecture-specific UAPI headers.
/// Rust reports the x32 ABI with `target_arch = "x86_64"`.
#[cfg(target_os = "linux")]
fn linux_o_nofollow_flag() -> io::Result<i32> {
    #[cfg(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "m68k",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))]
    {
        Ok(0o100000)
    }

    #[cfg(any(
        target_arch = "csky",
        target_arch = "hexagon",
        target_arch = "loongarch64",
        target_arch = "mips",
        target_arch = "mips32r6",
        target_arch = "mips64",
        target_arch = "mips64r6",
        target_arch = "riscv32",
        target_arch = "riscv64",
        target_arch = "s390x",
        target_arch = "sparc",
        target_arch = "sparc64",
        target_arch = "x86",
        target_arch = "x86_64"
    ))]
    {
        Ok(0o400000)
    }

    #[cfg(not(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "m68k",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "csky",
        target_arch = "hexagon",
        target_arch = "loongarch64",
        target_arch = "mips",
        target_arch = "mips32r6",
        target_arch = "mips64",
        target_arch = "mips64r6",
        target_arch = "riscv32",
        target_arch = "riscv64",
        target_arch = "s390x",
        target_arch = "sparc",
        target_arch = "sparc64",
        target_arch = "x86",
        target_arch = "x86_64"
    )))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "audit append does not know the target Linux O_NOFOLLOW flag",
        ))
    }
}

#[cfg(target_os = "linux")]
fn anchored_child(parent: &File, name: &std::ffi::OsStr) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    Ok(PathBuf::from(format!("/proc/self/fd/{}/", parent.as_raw_fd())).join(name))
}

#[cfg(not(target_os = "linux"))]
fn anchored_child(_parent: &File, _name: &std::ffi::OsStr) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "durable audit append requires Linux /proc/self/fd directory anchoring",
    ))
}

fn open_directory(path: &Path) -> io::Result<File> {
    let guard = oa_sealed::Sealed::production();
    check_seal(guard, path)?;
    // seal-allow: pin the guarded parent directory descriptor for anchored append and fsync.
    let file = File::open(path)?;
    guard.verify_open(path, &file)?;
    if !file.metadata()?.is_dir() {
        return Err(io::Error::other("audit log parent is not a directory"));
    }
    Ok(file)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    thread_local! {
        pub(super) static CUT_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static WRITE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static DIRECTORY_SYNC_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    use super::*;
    use oa_audit_core::{details, target, Action, Role, DETAILS_CAPACITY};

    /// Where each V2 record of `data` ends.
    fn v2_ends(data: &[u8]) -> Vec<usize> {
        let mut ends = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let target_len = usize::from(data[at + V2_HEAD_BYTES - 1]);
            let details_at = at + V2_HEAD_BYTES + target_len;
            let details_len =
                usize::from(u16::from_le_bytes([data[details_at], data[details_at + 1]]));
            at = details_at + 2 + details_len + V2_TAIL_BYTES;
            ends.push(at);
        }
        ends
    }

    // The V1 layout is only read now; these build it, for the tests of the legacy reader.
    fn chain(checkpoint: Checkpoint, event: Event) -> Result<Record, AuditError> {
        chain_in(Format::V1, checkpoint, event)
    }
    fn encode(record: &Record, out: &mut [u8; RECORD_BYTES]) -> Result<(), AuditError> {
        crate::encoding::encode(record, out)
    }

    fn event(action: Action) -> Event {
        let (target, target_len) = target(b"svc-1").unwrap();
        let (details, details_len) = details(b"approved").unwrap();
        Event {
            principal: 4,
            role: Role::Configure,
            action,
            target,
            target_len,
            time_ns: 99,
            details,
            details_len,
        }
    }

    fn path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("oa-audit-{tag}-{}", std::process::id()))
    }

    // REQ: OA-AUDIT-008
    #[test]
    fn principal_registry_loader_checks_external_pin_and_parses_exact_opened_bytes() {
        let file = path("principals");
        let _ = std::fs::remove_file(&file);
        let bytes = b"OACERT-LOCAL-PRINCIPALS-V2\n7\tconfigure\tenabled\n11\toperate\tdisabled\n";
        std::fs::write(&file, bytes).unwrap();
        let pin = oa_sha256::core::sha256::sha256(bytes);
        let registry = load_principal_registry(&file, pin).unwrap();
        assert_eq!(registry.len(), 2);
        assert!(matches!(
            load_principal_registry(&file, [0; 32]),
            Err(RegistryLoadError::DigestMismatch)
        ));
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-008
    #[test]
    fn principal_registry_loader_refuses_oversize_and_sealed_paths() {
        let file = path("principals-oversize");
        let _ = std::fs::remove_file(&file);
        std::fs::write(&file, vec![b'X'; MAX_PRINCIPAL_REGISTRY_BYTES + 1]).unwrap();
        assert!(matches!(
            load_principal_registry(&file, [0; 32]),
            Err(RegistryLoadError::TooLarge)
        ));

        let sealed = std::env::temp_dir()
            .join(format!("oa-audit-sealed-registry-{}", std::process::id()))
            .join("scds")
            .join("rec-20261119")
            .join("day2-synthetic")
            .join("principals.txt");
        assert!(load_principal_registry(&sealed, [0; 32]).is_err());
        assert!(!sealed.exists());
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-001, OA-AUDIT-003, OA-AUDIT-004
    #[test]
    fn append_verifies_trusted_tail_and_detects_deletion_reorder_and_tamper() {
        let file = path("chain");
        let _ = std::fs::remove_file(&file);
        let first = append(
            &file,
            oa_audit_core::genesis(),
            event(Action::Certification),
        )
        .unwrap();
        let second = append(&file, first, event(Action::QuarantineRelease)).unwrap();
        assert_eq!(verify(&file, second).unwrap(), second);
        let data = std::fs::read(&file).unwrap();
        let ends = v2_ends(&data);
        assert_eq!(ends.len(), 2);
        let one = ends[0];

        std::fs::write(&file, data.get(..one).unwrap()).unwrap();
        assert!(matches!(
            verify(&file, second),
            Err(LogError::Truncated { sequence: 2 })
        ));

        let mut reordered = Vec::with_capacity(data.len());
        reordered.extend_from_slice(data.get(one..).unwrap());
        reordered.extend_from_slice(data.get(..one).unwrap());
        std::fs::write(&file, reordered).unwrap();
        assert!(verify(&file, second).is_err());

        let mut tampered = data;
        if let Some(byte) = tampered.get_mut(40) {
            *byte ^= 1;
        }
        std::fs::write(&file, tampered).unwrap();
        assert!(verify(&file, second).is_err());
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-001, OA-UI-026
    #[test]
    fn a_controller_entry_record_decodes_with_its_action_and_role() {
        let file = path("controller-entry");
        let _ = std::fs::remove_file(&file);
        let mut entry = event(Action::ControllerEntry);
        entry.role = Role::Operate;
        let checkpoint = append(&file, oa_audit_core::genesis(), entry).unwrap();
        let mut seen = Vec::new();
        let end = read_records(&file, checkpoint, &mut |record| seen.push(record)).unwrap();
        assert_eq!(end, checkpoint);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].event.action, Action::ControllerEntry);
        assert_eq!(seen[0].event.role, Role::Operate);
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn truncated_record_and_missing_expected_tail_fail_closed() {
        let file = path("truncated");
        let _ = std::fs::remove_file(&file);
        let checkpoint = append(
            &file,
            oa_audit_core::genesis(),
            event(Action::Certification),
        )
        .unwrap();
        let data = std::fs::read(&file).unwrap();
        std::fs::write(&file, data.get(..(data.len() - 1)).unwrap()).unwrap();
        assert!(matches!(
            verify(&file, checkpoint),
            Err(LogError::IncompleteRecord { .. })
        ));
        assert_eq!(DETAILS_CAPACITY, 20_480);
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-011
    #[test]
    fn verifier_returns_role_denied_for_a_hash_consistent_wrong_role_action() {
        let file = path("wrong-role");
        let _ = std::fs::remove_file(&file);
        let checkpoint = append(
            &file,
            oa_audit_core::genesis(),
            event(Action::Certification),
        )
        .unwrap();
        let mut bytes = std::fs::read(&file).unwrap();
        let role_offset = b"OA-AUDIT-CHAIN-V2\0".len() + 1 + 8 + 8 + 8;
        *bytes.get_mut(role_offset).unwrap() = oa_audit_core::Role::Monitor as u8;
        // The digest covers every byte before it; the closing length follows it.
        let digest_start = bytes.len().checked_sub(36).unwrap();
        let digest = oa_sha256::core::sha256::sha256(bytes.get(..digest_start).unwrap());
        bytes
            .get_mut(digest_start..digest_start + 32)
            .unwrap()
            .copy_from_slice(&digest);
        std::fs::write(&file, bytes).unwrap();
        assert!(matches!(
            verify(&file, checkpoint),
            Err(LogError::BrokenRecord {
                error: AuditError::RoleDenied,
                ..
            })
        ));
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-003, OA-AUDIT-005
    #[test]
    fn audit_failure_does_not_run_committed_action() {
        let file = path("failure");
        let _ = std::fs::remove_file(&file);
        let mut denied = event(Action::MigrationFlip);
        denied.role = Role::Operate;
        let called = std::cell::Cell::new(false);
        let result = append_before_commit(&file, oa_audit_core::genesis(), denied, || {
            called.set(true);
            Ok::<(), ()>(())
        });
        assert!(result.is_err());
        assert!(!called.get());
        assert!(!file.exists());
    }

    // REQ: OA-AUDIT-006
    #[test]
    fn protected_aliases_are_refused_before_log_io() {
        let root = std::env::temp_dir().join(format!("oa-audit-seal-{}", std::process::id()));
        let protected = root
            .join("scds")
            .join("rec-20261119")
            .join("day2-synthetic")
            .join("audit.log");
        let _ = std::fs::remove_dir_all(&root);
        assert!(open_log_read(&protected).is_err());
        assert!(append(
            &protected,
            oa_audit_core::genesis(),
            event(Action::Certification)
        )
        .is_err());
        assert!(!protected.exists());
    }

    #[cfg(target_os = "linux")]
    // REQ: OA-AUDIT-006
    #[test]
    fn append_open_stays_anchored_to_verified_parent_after_rename_and_replacement() {
        let root = std::env::temp_dir().join(format!("oa-audit-parent-{}", std::process::id()));
        let moved = root.with_extension("moved");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&moved);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("audit.log");
        let parent = open_directory(&root).unwrap();
        std::fs::rename(&root, &moved).unwrap();
        std::fs::create_dir_all(&root).unwrap();

        let mut file = open_log_append_at(&path, &parent).unwrap();
        file.try_lock().unwrap();
        file.write_all(b"synthetic").unwrap();
        file.sync_all().unwrap();
        parent.sync_all().unwrap();

        assert_eq!(
            std::fs::read(moved.join("audit.log")).unwrap(),
            b"synthetic"
        );
        assert!(!root.join("audit.log").exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&moved);
    }

    #[cfg(target_os = "linux")]
    // REQ: OA-AUDIT-006
    #[test]
    fn append_refuses_leaf_symlinks_without_touching_the_target() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!("oa-audit-symlink-{}", std::process::id()));
        let target_root = root.with_extension("target");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&target_root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&target_root).unwrap();
        let target = target_root.join("existing.log");
        std::fs::write(&target, b"sentinel").unwrap();
        let path = root.join("audit.log");
        symlink(&target, &path).unwrap();
        let parent = open_directory(&root).unwrap();

        assert!(open_log_append_at(&path, &parent).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"sentinel");
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&target_root);
    }

    #[cfg(target_os = "linux")]
    // REQ: OA-AUDIT-003
    #[test]
    fn lock_contention_fails_before_commit_without_waiting() {
        let root = std::env::temp_dir().join(format!("oa-audit-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("audit.log");
        let parent = open_directory(&root).unwrap();
        let locked = open_log_append_at(&path, &parent).unwrap();
        locked.try_lock().unwrap();

        let called = std::cell::Cell::new(false);
        let result = append_before_commit(
            &path,
            oa_audit_core::genesis(),
            event(Action::Certification),
            || {
                called.set(true);
                Ok::<(), ()>(())
            },
        );
        assert!(result.is_err());
        assert!(!called.get());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        drop(locked);
        let _ = std::fs::remove_dir_all(root);
    }

    // The previous append, kept as the oracle: it re-reads and re-hashes the whole chain and
    // syncs the directory on every append.
    fn append_record_full(
        path: &Path,
        expected: Checkpoint,
        event: Event,
    ) -> Result<Record, LogError> {
        let parent = path
            .parent()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let directory = open_directory(parent)?;
        let mut file = open_log_append_at(path, &directory)?;
        file.try_lock().unwrap();
        verify_file(&mut file, expected, &mut |_| {})?;
        let record = chain_in(Format::V2, expected, event)?;
        file.write_all(&encode_v2(&record)?)?;
        file.sync_all()?;
        directory.sync_all()?;
        Ok(record)
    }

    fn numbered_event(index: u64) -> Event {
        let mut next = event(Action::Certification);
        next.principal = index + 1;
        next.time_ns = index * 7 + 1;
        next
    }

    fn three_record_log(tag: &str) -> (std::path::PathBuf, Checkpoint, Vec<u8>) {
        let file = path(tag);
        let _ = std::fs::remove_file(&file);
        let mut checkpoint = oa_audit_core::genesis();
        for index in 0..3 {
            checkpoint = append(&file, checkpoint, numbered_event(index)).unwrap();
        }
        let data = std::fs::read(&file).unwrap();
        assert_eq!(v2_ends(&data).len(), 3);
        (file, checkpoint, data)
    }

    // REQ: OA-AUDIT-003, OA-AUDIT-004
    #[test]
    fn append_output_is_byte_identical_to_the_full_verify_oracle() {
        let reference = path("equiv-reference");
        let fast = path("equiv-fast");
        let oracle = path("equiv-oracle");
        for file in [&reference, &fast, &oracle] {
            let _ = std::fs::remove_file(file);
        }
        let mut expected_bytes = Vec::new();
        let mut checkpoints = Vec::new();
        let mut state = oa_audit_core::genesis();
        for index in 0..2000 {
            let record = chain_in(Format::V2, state, numbered_event(index)).unwrap();
            expected_bytes.extend_from_slice(&encode_v2(&record).unwrap());
            state = checkpoint(&record);
            checkpoints.push(state);
        }
        let mut fast_state = oa_audit_core::genesis();
        for (index, want) in checkpoints.iter().enumerate() {
            let (next, receipt) =
                append_receipt(&fast, fast_state, numbered_event(index as u64)).unwrap();
            assert_eq!(next, *want);
            assert_eq!(receipt.sequence, want.count);
            assert_eq!(receipt.digest, want.tail);
            fast_state = next;
        }
        assert_eq!(std::fs::read(&fast).unwrap(), expected_bytes);
        assert_eq!(verify(&fast, state).unwrap(), state);

        // The oracle itself is quadratic; run it on the first 100 records and compare.
        let mut oracle_state = oa_audit_core::genesis();
        for (index, want) in checkpoints.iter().take(100).enumerate() {
            let record =
                append_record_full(&oracle, oracle_state, numbered_event(index as u64)).unwrap();
            oracle_state = checkpoint(&record);
            assert_eq!(oracle_state, *want);
        }
        assert_eq!(
            std::fs::read(&oracle).unwrap(),
            expected_bytes[..v2_ends(&expected_bytes)[99]]
        );
        for file in [&reference, &fast, &oracle] {
            let _ = std::fs::remove_file(file);
        }
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn append_refuses_truncation_and_extension_of_the_log() {
        let (file, checkpoint, data) = three_record_log("tail-length");
        let next = || numbered_event(9);
        let ends = v2_ends(&data);
        let mut with_fourth = data.clone();
        let fourth = {
            let (file4, _, data4) = {
                let mut cp = checkpoint;
                let file4 = path("tail-length-fourth");
                let _ = std::fs::remove_file(&file4);
                std::fs::write(&file4, &data).unwrap();
                cp = append(&file4, cp, numbered_event(3)).unwrap();
                let bytes = std::fs::read(&file4).unwrap();
                (file4, cp, bytes)
            };
            let _ = std::fs::remove_file(file4);
            data4[data.len()..].to_vec()
        };
        with_fourth.extend_from_slice(&fourth);
        let cases: [(Vec<u8>, bool); 7] = [
            (data[..data.len() - 1].to_vec(), false),
            (data[..ends[1]].to_vec(), false),
            (data[..ends[1] + 1].to_vec(), false),
            ([&data[..], &[0u8][..]].concat(), false),
            ([&data[..], &[0u8; 100][..]].concat(), false),
            (with_fourth, false),
            ([&data[..], &data[..ends[0]]].concat(), false),
        ];
        for (index, (bytes, _)) in cases.iter().enumerate() {
            std::fs::write(&file, bytes).unwrap();
            let result = append(&file, checkpoint, next());
            match index {
                0 | 2 | 3 | 4 => assert!(
                    matches!(result, Err(LogError::IncompleteRecord { sequence: 4 })),
                    "case {index}: {result:?}"
                ),
                1 => assert!(matches!(result, Err(LogError::Truncated { sequence: 3 }))),
                5 => assert!(matches!(result, Err(LogError::CheckpointMismatch))),
                _ => assert!(
                    matches!(result, Err(LogError::BrokenRecord { sequence: 3, .. })),
                    "case {index}: {result:?}"
                ),
            }
            assert_eq!(std::fs::read(&file).unwrap(), *bytes, "case {index}");
            assert!(verify(&file, checkpoint).is_err(), "case {index}");
        }
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn append_refuses_a_changed_last_record_or_wrong_tail() {
        let (file, checkpoint, data) = three_record_log("tail-last");
        let last = v2_ends(&data)[1];
        let digest_byte = data.len() - 5;
        // Principal field, sequence field, stored digest, and the domain prefix.
        for (offset, sequence_case) in [
            (last + 40, false),
            (last + 19, true),
            (digest_byte, false),
            (last, false),
        ] {
            let mut bytes = data.clone();
            bytes[offset] ^= 1;
            std::fs::write(&file, &bytes).unwrap();
            let result = append(&file, checkpoint, numbered_event(9));
            assert!(
                matches!(result, Err(LogError::BrokenRecord { sequence: 3, .. })),
                "offset {offset} sequence_case {sequence_case}: {result:?}"
            );
            assert_eq!(std::fs::read(&file).unwrap(), bytes);
        }
        std::fs::write(&file, &data).unwrap();
        let mut wrong = checkpoint;
        wrong.tail[0] ^= 1;
        assert!(matches!(
            append(&file, wrong, numbered_event(9)),
            Err(LogError::CheckpointMismatch)
        ));
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn a_valid_record_out_of_place_at_the_end_is_refused_as_broken() {
        let (file, checkpoint, data) = three_record_log("tail-out-of-place");
        let mut bytes = data.clone();
        // Record 2 is a well-formed record, but not the one that belongs at position 3.
        let ends = v2_ends(&data);
        let second = bytes[ends[0]..ends[1]].to_vec();
        bytes[ends[1]..].copy_from_slice(&second);
        std::fs::write(&file, &bytes).unwrap();
        let result = append(&file, checkpoint, numbered_event(9));
        assert!(
            matches!(
                result,
                Err(LogError::BrokenRecord {
                    sequence: 3,
                    error: AuditError::InvalidChain
                })
            ),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let _ = std::fs::remove_file(file);
    }

    // The log has no cap on its record count (row w2-66): a checkpoint far past the old 65,536 is
    // checked against the file like any other, so an empty log is short of it, never refused for
    // its size; and a count that would wrap the sequence is the one refusal left.
    // REQ: OA-AUDIT-004
    #[test]
    fn the_log_has_no_cap_on_its_record_count_and_refuses_only_the_wrap() {
        let file = path("record-limit");
        let at = |count| Checkpoint {
            count,
            tail: [0; 32],
        };
        for count in [
            MAX_RECORDS,
            MAX_RECORDS + 1,
            MAX_RECORDS * 1_000,
            u64::from(u32::MAX) + 1,
        ] {
            let _ = std::fs::remove_file(&file);
            let result = append(&file, at(count), numbered_event(1));
            assert!(
                matches!(result, Err(LogError::Truncated { sequence: 1 })),
                "count {count}: {result:?}"
            );
            let result = verify(&file, at(count));
            assert!(
                matches!(result, Err(LogError::Truncated { sequence: 1 })),
                "count {count}: {result:?}"
            );
        }
        // At the largest count nothing is computed from it that could wrap: the file is missing.
        let _ = std::fs::remove_file(&file);
        let result = append(&file, at(u64::MAX), numbered_event(1));
        assert!(
            matches!(result, Err(LogError::Truncated { sequence: 1 })),
            "{result:?}"
        );
        let _ = std::fs::remove_file(file);
    }

    // Derivation: three records are appended; a crash in the middle of the fourth leaves 9 bytes
    // of it (a record is far longer, so 9 is a head cut short). The cut keeps the three whole
    // records, removes the 9 bytes, and returns the checkpoint after the third (count 3, the file
    // as long as it was before the fourth). The chain then verifies and the next append goes on.
    // A flipped byte in the second record is a forgery, not a crash: nothing is cut and the error
    // names it.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_chain_torn_in_its_last_record_is_cut_back_to_the_last_whole_one_and_a_forgery_is_not() {
        let file = path("torn-tail");
        let _ = std::fs::remove_file(&file);
        let mut at = oa_audit_core::genesis();
        for n in 0..3 {
            at = append(&file, at, numbered_event(n)).unwrap();
        }
        let whole = std::fs::read(&file).unwrap();
        let fourth = append(&file, at, numbered_event(3)).unwrap();
        assert_eq!(fourth.count, 4);
        let all = std::fs::read(&file).unwrap();
        std::fs::write(&file, &all[..whole.len() + 9]).unwrap();
        assert!(
            verify(&file, fourth).is_err(),
            "a torn chain is refused as it stands"
        );
        let cut = cut_torn_tail(&file).unwrap();
        assert_eq!(cut.cut_bytes, 9);
        assert_eq!(cut.verified.checkpoint, at);
        assert_eq!(cut.verified.bytes, whole.len() as u64);
        assert_eq!(std::fs::read(&file).unwrap(), whole);
        verify(&file, at).unwrap();
        let again = append(&file, at, numbered_event(9)).unwrap();
        assert_eq!(again.count, 4);
        // Nothing to cut in a whole chain.
        assert_eq!(cut_torn_tail(&file).unwrap().cut_bytes, 0);
        // A forgery is left alone.
        let mut forged = std::fs::read(&file).unwrap();
        let middle = whole.len() / 2;
        forged[middle] ^= 0x40;
        std::fs::write(&file, &forged).unwrap();
        assert!(cut_torn_tail(&file).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), forged, "nothing was cut");
        let _ = std::fs::remove_file(file);
    }

    // Derivation: three events appended with the sync deferred leave the same bytes as three
    // appended with it, because only the time of the sync differs. The file is not left locked by
    // the deferral (the second and third appends meet no "locked" refusal though the first one's sync
    // has not run), one job covers all three, and the job runs once and is then gone.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_deferred_sync_leaves_the_bytes_of_a_synced_append_and_the_log_unlocked() {
        let plain = path("sync-plain");
        let deferred = path("sync-deferred");
        let _ = std::fs::remove_file(&plain);
        let _ = std::fs::remove_file(&deferred);
        let mut at = oa_audit_core::genesis();
        for n in 0..3 {
            at = append(&plain, at, numbered_event(n)).unwrap();
        }
        let mut later = oa_audit_core::genesis();
        defer_syncs(true);
        for n in 0..3 {
            later = append(&deferred, later, numbered_event(n)).unwrap();
        }
        defer_syncs(false);
        let job = take_deferred_syncs().expect("the appends left a sync");
        assert_eq!(later, at);
        assert_eq!(
            std::fs::read(&plain).unwrap(),
            std::fs::read(&deferred).unwrap()
        );
        job().unwrap();
        assert!(take_deferred_syncs().is_none());
        // With the deferral off an append syncs as before and leaves nothing to take.
        later = append(&deferred, later, numbered_event(3)).unwrap();
        assert_eq!(later.count, 4);
        assert!(take_deferred_syncs().is_none());
        let _ = std::fs::remove_file(plain);
        let _ = std::fs::remove_file(deferred);
    }

    // Derivation: a chain of three records, the last of them altered in any one byte. Whatever the
    // byte, the answer is one of two: an error with the file untouched (the record is whole and
    // does not verify, or does not decode), or a cut of exactly that last record (the byte made
    // its length read as a file that ends too soon, which a crash also does) with the checkpoint
    // of the second. Never an acceptance of the altered record: the checkpoint returned is never
    // the one of three records, and the altered byte never stays in the file as a good record.
    // This holds the three links of a record (its number, the digest before it and its own
    // digest) to be each checked: an alteration of one of them alone is refused.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_last_record_altered_in_any_one_byte_is_refused_or_cut_and_never_accepted() {
        let file = path("last-altered");
        let _ = std::fs::remove_file(&file);
        let mut at = oa_audit_core::genesis();
        let mut second = oa_audit_core::genesis();
        for n in 0..3 {
            at = append(&file, at, numbered_event(n)).unwrap();
            if n == 1 {
                second = at;
            }
        }
        let good = std::fs::read(&file).unwrap();
        let before_last = good.len() - {
            let two = path("last-altered-two");
            let _ = std::fs::remove_file(&two);
            let mut x = oa_audit_core::genesis();
            for n in 0..2 {
                x = append(&two, x, numbered_event(n)).unwrap();
            }
            assert_eq!(x, second);
            let len = std::fs::read(&two).unwrap().len();
            let _ = std::fs::remove_file(two);
            good.len() - len
        };
        let (mut refused, mut cut) = (0, 0);
        for index in before_last..good.len() {
            let mut altered = good.clone();
            altered[index] ^= 0x01;
            std::fs::write(&file, &altered).unwrap();
            match cut_torn_tail(&file) {
                Err(_) => {
                    refused += 1;
                    assert_eq!(std::fs::read(&file).unwrap(), altered, "byte {index}");
                }
                Ok(done) => {
                    cut += 1;
                    assert_eq!(done.verified.checkpoint, second, "byte {index}");
                    assert_eq!(
                        std::fs::read(&file).unwrap(),
                        good[..before_last],
                        "byte {index}"
                    );
                }
            }
        }
        assert!(refused > 0 && refused + cut == good.len() - before_last);
        let _ = std::fs::remove_file(file);
    }

    // A write that fails part way leaves no partial record behind: the file is cut back to the
    // checkpoint's length and the next append goes through.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_write_that_fails_part_way_is_rolled_back_so_the_next_append_goes_through() {
        let file = path("rollback");
        let _ = std::fs::remove_file(&file);
        let first = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        let before = std::fs::read(&file).unwrap();
        let mut handle = OpenOptions::new().append(true).open(&file).unwrap();
        let want = before.len() as u64;
        let result = write_rolling_back(&mut handle, want, Path::new("."), &|| {}, &mut |file| {
            file.write_all(&[7u8; 1_000])?;
            Err(io::Error::other("disk full"))
        });
        assert!(matches!(
            result,
            Err(WriteFailure {
                cut_failed: false,
                ..
            })
        ));
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let second = append(&file, first, numbered_event(1)).unwrap();
        assert_eq!(second.count, 2);
        verify(&file, second).unwrap();
        let _ = std::fs::remove_file(file);
    }

    // Entries the log could not record are counted with their times; when it takes one again a
    // gap record with the count and the times is written ahead of it in the same append, and the
    // chain verifies whole.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_failed_append_is_counted_and_the_next_good_one_is_preceded_by_a_gap_record() {
        let dir = std::env::temp_dir().join(format!("oa-audit-gap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("chain.log");
        let mut gap = Gap::default();
        assert!(!gap.alarm());
        // The directory is missing: the append fails with an I/O error, twice.
        for index in [3, 4] {
            let result = append_receipt_resuming(
                &file,
                oa_audit_core::genesis(),
                numbered_event(index),
                &mut gap,
            );
            assert!(matches!(result, Err(LogError::Io(_))), "{result:?}");
        }
        assert!(gap.alarm());
        assert_eq!(
            gap,
            Gap {
                lost: 2,
                first_ns: numbered_event(3).time_ns,
                last_ns: numbered_event(4).time_ns,
                length: None,
            }
        );
        // An error that is not an I/O failure is not counted.
        let mut bad = numbered_event(5);
        bad.principal = 0;
        let before = gap;
        assert!(append_receipt_resuming(&file, oa_audit_core::genesis(), bad, &mut gap).is_err());
        assert_eq!(gap, before);
        // The directory is back.
        std::fs::create_dir_all(&dir).unwrap();
        let resume = numbered_event(9);
        let (checkpoint, receipt) =
            append_receipt_resuming(&file, oa_audit_core::genesis(), resume, &mut gap).unwrap();
        assert!(!gap.alarm());
        assert_eq!(checkpoint.count, 2);
        assert_eq!(receipt.sequence(), 2);
        let mut seen = Vec::new();
        read_records(&file, checkpoint, &mut |record| seen.push(record)).unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].event.action, Action::ChainGap);
        let text = String::from_utf8_lossy(
            &seen[0].event.details[..usize::from(seen[0].event.details_len)],
        )
        .into_owned();
        assert_eq!(
            text,
            format!(
                "CHAIN-GAP-V1\nlost\t2\nfirst_ns\t{}\nlast_ns\t{}\nresumed_ns\t{}\n",
                numbered_event(3).time_ns,
                numbered_event(4).time_ns,
                resume.time_ns
            )
        );
        assert_eq!(seen[1].event, resume);
        // A later append carries no marker.
        let (third, _) =
            append_receipt_resuming(&file, checkpoint, numbered_event(10), &mut gap).unwrap();
        assert_eq!(third.count, 3);
        verify(&file, third).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    // REQ: OA-AUDIT-003
    #[test]
    fn only_the_append_at_count_zero_syncs_the_directory() {
        let at = |count| Checkpoint {
            count,
            tail: [0; 32],
        };
        assert!(creates_directory_entry(at(0)));
        assert!(!creates_directory_entry(at(1)));
        assert!(!creates_directory_entry(at(2)));
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn middle_record_change_is_left_to_the_full_verify() {
        let (file, checkpoint, data) = three_record_log("tail-middle");
        let mut bytes = data;
        // The first record: not the last, and not the one before it, which append also reads.
        bytes[40] ^= 1;
        std::fs::write(&file, &bytes).unwrap();
        let after = append(&file, checkpoint, numbered_event(3)).unwrap();
        assert_eq!(after.count, 4);
        assert_eq!(
            v2_ends(&std::fs::read(&file).unwrap()).len(),
            4,
            "the new record is the fourth"
        );
        assert!(matches!(
            verify(&file, after),
            Err(LogError::BrokenRecord { sequence: 1, .. })
        ));
        assert!(matches!(
            read_records(&file, after, &mut |_| {}),
            Err(LogError::BrokenRecord { sequence: 1, .. })
        ));
        assert!(matches!(
            verify_file(&mut File::open(&file).unwrap(), after, &mut |_| {}),
            Err(LogError::BrokenRecord { sequence: 1, .. })
        ));
        let _ = std::fs::remove_file(file);
    }

    // REQ: OA-AUDIT-004
    #[test]
    fn append_at_count_zero_needs_a_missing_or_empty_log() {
        let file = path("tail-zero");
        let genesis = oa_audit_core::genesis();
        let _ = std::fs::remove_file(&file);
        let first = append(&file, genesis, numbered_event(0)).unwrap();
        assert_eq!(first.count, 1);
        let one = std::fs::metadata(&file).unwrap().len();

        std::fs::write(&file, b"").unwrap();
        append(&file, genesis, numbered_event(0)).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), one);

        let full = std::fs::read(&file).unwrap();
        assert!(matches!(
            append(&file, genesis, numbered_event(0)),
            Err(LogError::CheckpointMismatch)
        ));
        assert_eq!(std::fs::read(&file).unwrap(), full);

        std::fs::write(&file, b"").unwrap();
        let mut bad_tail = genesis;
        bad_tail.tail[0] = 1;
        assert!(matches!(
            append(&file, bad_tail, numbered_event(0)),
            Err(LogError::CheckpointMismatch)
        ));
        assert_eq!(std::fs::metadata(&file).unwrap().len(), 0);
        let _ = std::fs::remove_file(file);
    }

    // Manual before/after timing: cargo test --release -p oa-audit-log append_timing -- --ignored --nocapture
    #[test]
    #[ignore = "timing harness"]
    fn append_timing() {
        for count in [1u64, 100, 300, 1000, 10_000] {
            for old in [true, false] {
                if old && count > 300 {
                    continue;
                }
                let file = path("timing");
                let _ = std::fs::remove_file(&file);
                let mut state = oa_audit_core::genesis();
                let start = std::time::Instant::now();
                for index in 0..count {
                    let record = if old {
                        append_record_full(&file, state, numbered_event(index)).unwrap()
                    } else {
                        append_record(&file, state, numbered_event(index)).unwrap()
                    };
                    state = checkpoint(&record);
                }
                let total = start.elapsed();
                println!(
                    "{} appends={count} total={total:?}",
                    if old { "old" } else { "new" }
                );
                let _ = std::fs::remove_file(&file);
            }
        }
    }

    // The verify part alone, without any fsync, on a 10,000-record log.
    #[test]
    #[ignore = "timing harness"]
    fn append_verify_part_timing() {
        let file = path("timing-verify");
        let _ = std::fs::remove_file(&file);
        let mut state = oa_audit_core::genesis();
        let mut all = Vec::new();
        for index in 0..10_000 {
            let record = chain(state, numbered_event(index)).unwrap();
            let mut bytes = [0u8; RECORD_BYTES];
            encode(&record, &mut bytes).unwrap();
            all.extend_from_slice(&bytes);
            state = checkpoint(&record);
        }
        std::fs::write(&file, &all).unwrap();
        let mut handle = File::open(&file).unwrap();
        let start = std::time::Instant::now();
        verify_file(&mut handle, state, &mut |_| {}).unwrap();
        println!("old verify part at 10000 records: {:?}", start.elapsed());
        let mut handle = OpenOptions::new()
            .read(true)
            .append(true)
            .open(&file)
            .unwrap();
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            verify_tail(&mut handle, state).unwrap();
        }
        println!(
            "new verify part at 10000 records: {:?} per call",
            start.elapsed() / 1000
        );
        let _ = std::fs::remove_file(&file);
    }

    fn dir_path(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-audit-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // A cut that fails leaves a partial record in the log, so the log is poisoned: every later
    // append is refused with the cause, as a loss the caller counts, and nothing more is written.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_rollback_that_fails_poisons_the_log_and_later_appends_state_the_cause() {
        let dir = dir_path("poison");
        let file = dir.join("chain.log");
        let first = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        let one = std::fs::metadata(&file).unwrap().len();
        let mut gap = Gap::default();
        WRITE_FAILS.with(|flag| flag.set(true));
        CUT_FAILS.with(|flag| flag.set(true));
        let failed = append_receipt_resuming(&file, first, numbered_event(1), &mut gap);
        WRITE_FAILS.with(|flag| flag.set(false));
        CUT_FAILS.with(|flag| flag.set(false));
        assert!(matches!(failed, Err(LogError::Io(_))));
        assert!(std::fs::metadata(&file).unwrap().len() > one);
        // The cut now works, but the process still refuses: the log is not known to be repaired.
        let refused = append_receipt_resuming(&file, first, numbered_event(2), &mut gap);
        let Err(LogError::Io(error)) = refused else {
            panic!("expected a refusal naming the cause")
        };
        assert!(error.to_string().contains("could not be rolled back"));
        assert_eq!(gap.lost(), 2, "both entries are counted as lost");
        let _ = std::fs::remove_dir_all(dir);
    }

    // A failed cut that did not happen (the usual rollback) poisons nothing.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_rollback_that_works_does_not_poison_the_log() {
        let dir = dir_path("no-poison");
        let file = dir.join("chain.log");
        let first = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        let one = std::fs::metadata(&file).unwrap().len();
        WRITE_FAILS.with(|flag| flag.set(true));
        let failed = append(&file, first, numbered_event(1));
        WRITE_FAILS.with(|flag| flag.set(false));
        assert!(matches!(failed, Err(LogError::Io(_))));
        assert_eq!(std::fs::metadata(&file).unwrap().len(), one);
        append(&file, first, numbered_event(1)).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    // The directory entry is synced before the first record is written, so a failed sync leaves
    // the log empty and the genesis append can be tried again.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_failed_directory_sync_at_genesis_leaves_no_record() {
        let dir = dir_path("dir-sync");
        let file = dir.join("chain.log");
        DIRECTORY_SYNC_FAILS.with(|flag| flag.set(true));
        let failed = append(&file, oa_audit_core::genesis(), numbered_event(0));
        DIRECTORY_SYNC_FAILS.with(|flag| flag.set(false));
        assert!(matches!(failed, Err(LogError::Io(_))));
        assert_eq!(std::fs::metadata(&file).map_or(0, |m| m.len()), 0);
        let again = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        assert_eq!(again.count, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    // The marker and the entry that follows it are one write.
    // REQ: OA-AUDIT-004
    #[test]
    fn the_marker_and_the_entry_are_one_write() {
        let dir = dir_path("one-write");
        let file = dir.join("chain.log");
        let first = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        let one = std::fs::metadata(&file).unwrap().len();
        let mut gap = Gap::default();
        gap.lose(5);
        WRITE_FAILS.with(|flag| flag.set(true));
        let failed = append_receipt_resuming(&file, first, numbered_event(1), &mut gap);
        WRITE_FAILS.with(|flag| flag.set(false));
        assert!(failed.is_err());
        // The failed write cut back to the checkpoint: neither the marker nor the entry stayed.
        assert_eq!(std::fs::metadata(&file).unwrap().len(), one);
        assert_eq!(gap.lost(), 2);
        let (after, _) =
            append_receipt_resuming(&file, first, numbered_event(2), &mut gap).unwrap();
        assert_eq!(after.count, 3, "the entry, with the marker before it");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `count` entries from event 1 on; the one at index 2 has entries lost ahead of it.
    fn batch_of(count: u64) -> impl Fn() -> Box<dyn Iterator<Item = BatchEntry>> {
        move || {
            Box::new((0..count).map(|i| BatchEntry {
                event: Box::new(numbered_event(i + 1)),
                lost: (i == 2).then_some((4, 11, 13)),
            }))
        }
    }

    // Derivation: the bytes of a batch are those of as many appends, the marker of the entries lost
    // ahead of one of them included, and the disk is asked to write once and to sync once: the file
    // is taken, written and synced, three calls whatever the batch holds.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_batch_is_one_write_and_one_sync_and_the_bytes_of_as_many_appends() {
        let dir = dir_path("batch");
        let (one_by_one, batched) = (dir.join("one.log"), dir.join("batch.log"));
        let mut gaps = [Gap::default(), Gap::default()];
        let genesis = oa_audit_core::genesis();
        let mut at = Vec::new();
        for (file, gap) in [&one_by_one, &batched].into_iter().zip(&mut gaps) {
            at.push(
                append_receipt_resuming(file, genesis, numbered_event(0), gap)
                    .unwrap()
                    .0,
            );
        }
        let mut each = Vec::new();
        let mut last = at[0];
        for BatchEntry { event, lost } in batch_of(5)() {
            if let Some((lost, first, end)) = lost {
                gaps[0].account_lost(lost, first, end);
            }
            last = append_receipt_resuming(&one_by_one, last, *event, &mut gaps[0])
                .unwrap()
                .0;
            each.push(last);
        }
        let calls = std::cell::Cell::new(0);
        let call = || calls.set(calls.get() + 1);
        let reached =
            append_batch_resuming(&batched, at[1], &batch_of(5), &mut gaps[1], &call).unwrap();
        assert_eq!(reached, each, "the position after each entry");
        assert_eq!(calls.get(), 3);
        assert_eq!(
            std::fs::read(&one_by_one).unwrap(),
            std::fs::read(&batched).unwrap()
        );
        assert_eq!(gaps[0], gaps[1]);
        verify(&batched, last).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    // Derivation: a batch whose write fails is cut back and tried once more. When the disk takes it
    // then, no entry is lost; when it fails again all are, the ones lost ahead of the third among
    // them, the file is as it was, and the next entry is preceded by the marker with the count.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_batch_that_fails_is_tried_once_more_and_then_lost_whole_and_counted() {
        let dir = dir_path("batch-fails");
        let file = dir.join("chain.log");
        let mut gap = Gap::default();
        let genesis = oa_audit_core::genesis();
        let (first, _) =
            append_receipt_resuming(&file, genesis, numbered_event(0), &mut gap).unwrap();
        let before = std::fs::read(&file).unwrap();

        WRITE_FAILS.with(|flag| flag.set(true));
        let failed = append_batch_resuming(&file, first, &batch_of(5), &mut gap, &|| {});
        WRITE_FAILS.with(|flag| flag.set(false));
        assert!(matches!(failed, Err(LogError::Io(_))));
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(gap.lost(), 5 + 4);
        assert_eq!(gap.first_ns(), numbered_event(1).time_ns);
        assert_eq!(gap.last_ns(), numbered_event(5).time_ns);

        // The first try fails and the cut that follows it is the call after which the disk is well.
        WRITE_FAILS.with(|flag| flag.set(true));
        let calls = std::cell::Cell::new(0);
        let call = || {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                WRITE_FAILS.with(|flag| flag.set(false));
            }
        };
        let reached = append_batch_resuming(&file, first, &batch_of(2), &mut gap, &call).unwrap();
        WRITE_FAILS.with(|flag| flag.set(false));
        assert_eq!(reached.len(), 2);
        assert_eq!(reached[1].count, first.count + 1 + 2, "a marker and two");
        assert!(!gap.alarm());
        verify(&file, reached[1]).unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    // Only the log writes a gap record: the public appends refuse the action.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_caller_cannot_write_a_chain_gap_record() {
        let dir = dir_path("gap-refused");
        let file = dir.join("chain.log");
        let mut event = numbered_event(0);
        event.action = oa_audit_core::Action::ChainGap;
        assert!(matches!(
            append(&file, oa_audit_core::genesis(), event),
            Err(LogError::Audit(AuditError::InvalidEvent))
        ));
        assert!(matches!(
            append_receipt(&file, oa_audit_core::genesis(), event),
            Err(LogError::Audit(AuditError::InvalidEvent))
        ));
        let mut gap = Gap::default();
        assert!(matches!(
            append_receipt_resuming(&file, oa_audit_core::genesis(), event, &mut gap),
            Err(LogError::Audit(AuditError::InvalidEvent))
        ));
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    // A session that ends with a gap open writes the marker alone.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_gap_still_open_at_the_end_is_closed_by_a_marker_with_no_entry_after_it() {
        let dir = dir_path("final-marker");
        let file = dir.join("chain.log");
        let first = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        let mut gap = Gap::default();
        gap.lose(7);
        let end = append_gap_marker(&file, first, &numbered_event(7), &mut gap).unwrap();
        assert_eq!(end.count, 2);
        assert!(!gap.alarm());
        verify(&file, end).unwrap();
        // Nothing open: nothing written.
        assert_eq!(
            append_gap_marker(&file, end, &numbered_event(8), &mut gap).unwrap(),
            end
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn legacy_log(tag: &str, count: u64) -> (PathBuf, Checkpoint, Vec<u8>) {
        let file = path(tag);
        let mut state = oa_audit_core::genesis();
        let mut data = Vec::new();
        for index in 0..count {
            let record = chain(state, numbered_event(index)).unwrap();
            let mut bytes = [0u8; RECORD_BYTES];
            encode(&record, &mut bytes).unwrap();
            data.extend_from_slice(&bytes);
            state = checkpoint(&record);
        }
        std::fs::write(&file, &data).unwrap();
        (file, state, data)
    }

    // A V1 chain is read and verified as it was, by the full walk, the resumed walk and the
    // watcher, and is never appended to: the refusal names the format and the file is untouched.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_v1_chain_is_verified_and_read_but_never_appended_to() {
        let (file, state, data) = legacy_log("legacy", 3);
        assert_eq!(verify(&file, state).unwrap(), state);
        let mut seen = 0;
        assert_eq!(
            read_records(&file, state, &mut |_| seen += 1).unwrap(),
            state
        );
        assert_eq!(seen, 3);
        assert!(is_legacy_chain(&file).unwrap());
        // The resumed walk works on it too.
        let mut handle = File::open(&file).unwrap();
        let first = verify_from(
            &mut handle,
            Verified::genesis(),
            state,
            Some(2),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(first.checkpoint.count, 2);
        let rest = verify_from(&mut handle, first, state, None, &mut |_| {}).unwrap();
        assert_eq!(rest.checkpoint, state);
        // A change in it is found, as before.
        let mut tampered = data.clone();
        tampered[RECORD_BYTES + 40] ^= 1;
        std::fs::write(&file, &tampered).unwrap();
        assert!(matches!(
            verify(&file, state),
            Err(LogError::BrokenRecord { sequence: 2, .. })
        ));
        std::fs::write(&file, &data).unwrap();
        assert!(matches!(
            append(&file, state, numbered_event(9)),
            Err(LogError::LegacyFormat)
        ));
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let _ = std::fs::remove_file(file);
    }

    // A V2 file is told apart from a V1 one by its first bytes alone, and a file that is neither
    // is a broken first record, not a V2 chain.
    // REQ: OA-AUDIT-004
    #[test]
    fn the_format_is_read_from_the_first_bytes() {
        let file = path("format");
        let first = append(&file, oa_audit_core::genesis(), numbered_event(0)).unwrap();
        assert!(!is_legacy_chain(&file).unwrap());
        assert_eq!(verify(&file, first).unwrap(), first);
        std::fs::write(&file, b"not a chain at all, nothing like one").unwrap();
        assert!(matches!(
            verify(&file, first),
            Err(LogError::BrokenRecord { sequence: 1, .. })
        ));
        // A cut inside the domain is an incomplete first record.
        std::fs::write(&file, b"OA-AUDIT-CH").unwrap();
        assert!(matches!(
            verify(&file, first),
            Err(LogError::IncompleteRecord { sequence: 1 })
        ));
        let _ = std::fs::remove_file(file);
    }

    // A record cut inside its details length or its closing length is an incomplete record to the
    // reader, at the sequence of the record that was cut.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_v2_record_cut_in_a_length_field_is_incomplete_at_its_sequence() {
        let (file, checkpoint, data) = three_record_log("cut-length");
        let ends = v2_ends(&data);
        let start = ends[1];
        let details_len_at = start + V2_HEAD_BYTES + 5;
        for cut in [details_len_at + 1, ends[2] - 4, ends[2] - 2, ends[2] - 1] {
            std::fs::write(&file, &data[..cut]).unwrap();
            let result = verify(&file, checkpoint);
            assert!(
                matches!(result, Err(LogError::IncompleteRecord { sequence: 3 })),
                "cut at {cut}: {result:?}"
            );
        }
        let _ = std::fs::remove_file(file);
    }

    // The sizes the format promises: an entry with a short target and short details takes a few
    // hundred bytes, not the 20 KB of a fixed record.
    // REQ: OA-AUDIT-004
    #[test]
    fn an_entry_takes_what_it_holds_and_not_the_fixed_width() {
        let (_, _, data) = three_record_log("sizes");
        let each = data.len() / 3;
        assert!(each < 400, "{each} bytes per entry");
        assert!(each * 50 < RECORD_BYTES);
    }

    // The log is the length this session's last append left it at, or the append is refused: records
    // removed from the middle leave the last two intact, which the tail check alone accepts. The
    // refusal is a break, not a lost entry, and the file is untouched.
    // REQ: OA-AUDIT-004
    #[test]
    fn records_removed_from_the_middle_are_a_break_at_the_next_append() {
        let dir = dir_path("length");
        let file = dir.join("chain.log");
        let mut state = oa_audit_core::genesis();
        let mut gap = Gap::default();
        for index in 0..10 {
            let (next, _) =
                append_receipt_resuming(&file, state, numbered_event(index), &mut gap).unwrap();
            state = next;
        }
        assert_eq!(gap.length(), Some(std::fs::metadata(&file).unwrap().len()));
        let data = std::fs::read(&file).unwrap();
        let ends = v2_ends(&data);
        // Records 3 to 5 (indexes 2 to 4) deleted.
        let mut cut = data[..ends[1]].to_vec();
        cut.extend_from_slice(&data[ends[4]..]);
        std::fs::write(&file, &cut).unwrap();
        let result = append_receipt_resuming(&file, state, numbered_event(10), &mut gap);
        assert!(
            matches!(result, Err(LogError::LengthChanged { .. })),
            "{result:?}"
        );
        assert!(!gap.alarm(), "a break is not a lost entry");
        assert_eq!(std::fs::read(&file).unwrap(), cut);
        // Without the account the tail check alone takes it, and the full walk finds it.
        let after = append(&file, state, numbered_event(10)).unwrap();
        assert!(verify(&file, after).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    // An error from the record before the last names that record's sequence, not the last's.
    // REQ: OA-AUDIT-004
    #[test]
    fn a_broken_record_before_the_last_is_named_by_its_own_sequence() {
        let (file, checkpoint, data) = three_record_log("tail-before-last");
        let mut bytes = data;
        let first_end = v2_ends(&bytes)[0];
        bytes[first_end + 40] ^= 1;
        std::fs::write(&file, &bytes).unwrap();
        let result = append(&file, checkpoint, numbered_event(9));
        assert!(
            matches!(result, Err(LogError::BrokenRecord { sequence: 2, .. })),
            "{result:?}"
        );
        let _ = std::fs::remove_file(file);
    }
}
