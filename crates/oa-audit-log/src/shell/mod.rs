//! Durable bounded file operations. One fixed-size record is appended per action.
pub mod watch;
pub use crate::encoding::MAX_RECORDS;
use crate::encoding::{chain, checkpoint, decode, encode, RECORD_BYTES};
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
    BrokenRecord { sequence: u64, error: AuditError },
    CheckpointMismatch,
    Truncated { sequence: u64 },
    IncompleteRecord { sequence: u64 },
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

/// Verifies the records after `start` up to `expected`, and returns the prefix verified. The
/// record that ends `start` is read again and must carry the start's tail digest, so a resumed walk
/// refuses a log whose verified prefix has been replaced at its end; records before it are not
/// re-read (the full walk from genesis is `verify`). With `at_most` set, the walk stops after that
/// many records and returns the prefix reached, which is not yet `expected`.
pub fn verify_from(
    file: &mut File,
    start: Verified,
    expected: Checkpoint,
    at_most: Option<u64>,
    visitor: &mut impl FnMut(Record),
) -> Result<Verified, LogError> {
    let mut actual = start.checkpoint;
    let mut offset = start.bytes;
    if start.checkpoint.count > 0 {
        let record_bytes = u64::try_from(RECORD_BYTES).map_err(|_| LogError::CheckpointMismatch)?;
        let anchor = offset
            .checked_sub(record_bytes)
            .ok_or(LogError::CheckpointMismatch)?;
        file.seek(SeekFrom::Start(anchor))?;
        let mut bytes = [0u8; RECORD_BYTES];
        file.read_exact(&mut bytes)
            .map_err(|_| LogError::Truncated {
                sequence: start.checkpoint.count,
            })?;
        let sequence = start.checkpoint.count;
        let record = decode(&bytes).map_err(|error| LogError::BrokenRecord { sequence, error })?;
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
        let mut bytes = [0u8; RECORD_BYTES];
        let mut read = 0usize;
        while read < RECORD_BYTES {
            match file.read(bytes.get_mut(read..).ok_or(LogError::CheckpointMismatch)?)? {
                0 if read == 0 => {
                    return if actual == expected {
                        Ok(Verified {
                            checkpoint: actual,
                            bytes: offset,
                        })
                    } else if actual.count < expected.count {
                        Err(LogError::Truncated {
                            sequence: actual.count.saturating_add(1),
                        })
                    } else {
                        Err(LogError::CheckpointMismatch)
                    };
                }
                0 => {
                    return Err(LogError::IncompleteRecord {
                        sequence: actual.count.saturating_add(1),
                    });
                }
                count => {
                    read = read
                        .checked_add(count)
                        .ok_or(LogError::CheckpointMismatch)?
                }
            }
        }
        let sequence = actual.count.saturating_add(1);
        let record = decode(&bytes).map_err(|error| LogError::BrokenRecord { sequence, error })?;
        let next = chain(actual, record.event)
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
        offset = offset.saturating_add(u64::try_from(RECORD_BYTES).unwrap_or(u64::MAX));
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
    append_chain(path, expected, None, event).map(|(_, record)| record)
}

/// As [`append_record`], with an optional record before `event` written in the same append: the
/// pair is verified, written and synced as one, and rolled back together.
fn append_chain(
    path: &Path,
    expected: Checkpoint,
    first: Option<Event>,
    event: Event,
) -> Result<(Option<Record>, Record), LogError> {
    // Refuse invalid principals/roles/actions before opening or creating any filesystem entry.
    if let Some(first) = &first {
        validate_event(first)?;
    }
    validate_event(&event)?;
    let parent = path
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let poison_key = poison_key_of(path, parent);
    if is_poisoned(&poison_key) {
        return Err(io::Error::other(POISONED_TEXT).into());
    }
    let directory = open_directory(parent)?;
    let mut file = open_log_append_at(path, &directory)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "audit log is locked").into());
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    verify_tail(&mut file, expected)?;
    let (first_record, record) = match first {
        Some(first) => {
            let marker = chain(expected, first)?;
            let record = chain(checkpoint(&marker), event)?;
            (Some(marker), record)
        }
        None => (None, chain(expected, event)?),
    };
    let want = expected
        .count
        .checked_mul(u64::try_from(RECORD_BYTES).map_err(|_| LogError::CheckpointMismatch)?)
        .ok_or(LogError::CheckpointMismatch)?;
    // The directory entry is made durable before any record is written: a failure here leaves
    // the log empty, as it was, and there is nothing to roll back.
    if creates_directory_entry(expected) {
        #[cfg(test)]
        if tests::DIRECTORY_SYNC_FAILS.with(std::cell::Cell::get) {
            return Err(io::Error::other("directory sync refused by the test").into());
        }
        directory.sync_all()?;
    }
    // The marker and the entry go down in one write, so a crash leaves both or neither whole
    // records but never the entry without its marker at a record boundary.
    let mut bytes = Vec::with_capacity(RECORD_BYTES * 2);
    for record in first_record.iter().chain(std::iter::once(&record)) {
        let mut one = [0u8; RECORD_BYTES];
        encode(record, &mut one).map_err(|error| io::Error::other(format!("{error:?}")))?;
        bytes.extend_from_slice(&one);
    }
    write_rolling_back(&mut file, want, &mut |file| {
        #[cfg(test)]
        if tests::WRITE_FAILS.with(std::cell::Cell::get) {
            file.write_all(bytes.get(..10).unwrap_or(&[]))?;
            return Err(io::Error::other("write refused by the test"));
        }
        file.write_all(&bytes)?;
        file.sync_all()
    })
    .map_err(|failure| {
        if failure.cut_failed {
            poison(&poison_key);
        }
        LogError::Io(failure.error)
    })?;
    Ok((first_record, record))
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
    write: &mut dyn FnMut(&mut File) -> io::Result<()>,
) -> Result<(), WriteFailure> {
    write_rolling_back_with(file, want, write, &mut |file, want| {
        #[cfg(test)]
        if tests::CUT_FAILS.with(std::cell::Cell::get) {
            return Err(io::Error::other("cut refused by the test"));
        }
        file.set_len(want).and_then(|()| file.sync_all())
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
    match append_chain(path, expected, marker, event) {
        Ok((_, record)) => {
            *gap = Gap::default();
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
    match append_chain(path, expected, None, marker) {
        Ok((_, record)) => {
            *gap = Gap::default();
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

/// Check the length and the last record of an append descriptor against the trusted checkpoint.
fn verify_tail(file: &mut File, expected: Checkpoint) -> Result<(), LogError> {
    let record_bytes = u64::try_from(RECORD_BYTES).map_err(|_| LogError::CheckpointMismatch)?;
    let want = expected
        .count
        .checked_mul(record_bytes)
        .ok_or(LogError::CheckpointMismatch)?;
    let len = file.metadata()?.len();
    let next = expected.count.saturating_add(1);
    if len < want {
        let sequence = (len / record_bytes).saturating_add(1);
        return Err(if len % record_bytes == 0 {
            LogError::Truncated { sequence }
        } else {
            LogError::IncompleteRecord { sequence }
        });
    }
    if len > want {
        return Err(if len - want < record_bytes {
            LogError::IncompleteRecord { sequence: next }
        } else {
            LogError::CheckpointMismatch
        });
    }
    if expected.count == 0 {
        return if expected == oa_audit_core::genesis() {
            Ok(())
        } else {
            Err(LogError::CheckpointMismatch)
        };
    }
    file.seek(SeekFrom::Start(want - record_bytes))?;
    let mut bytes = [0u8; RECORD_BYTES];
    file.read_exact(&mut bytes)?;
    let sequence = expected.count;
    let broken = |error| LogError::BrokenRecord { sequence, error };
    // `decode` re-encodes the record, which refuses one whose digest is not the chain hash of its own
    // sequence, previous digest and event; what is left is that it sits at the expected position.
    let record = decode(&bytes).map_err(broken)?;
    if record.sequence != sequence {
        return Err(broken(AuditError::InvalidChain));
    }
    if record.digest != expected.tail {
        return Err(LogError::CheckpointMismatch);
    }
    Ok(())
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
        assert_eq!(data.len(), RECORD_BYTES * 2);

        std::fs::write(&file, data.get(..RECORD_BYTES).unwrap()).unwrap();
        assert!(matches!(
            verify(&file, second),
            Err(LogError::Truncated { sequence: 2 })
        ));

        let mut reordered = Vec::with_capacity(data.len());
        reordered.extend_from_slice(data.get(RECORD_BYTES..).unwrap());
        reordered.extend_from_slice(data.get(..RECORD_BYTES).unwrap());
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
        std::fs::write(&file, data.get(..(RECORD_BYTES - 1)).unwrap()).unwrap();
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
        let role_offset = b"OA-AUDIT-CHAIN-V1\0".len() + 1 + 8 + 8 + 8;
        *bytes.get_mut(role_offset).unwrap() = oa_audit_core::Role::Monitor as u8;
        let digest_start = bytes.len().checked_sub(32).unwrap();
        bytes.get_mut(digest_start..).unwrap().fill(0);
        let digest = oa_sha256::core::sha256::sha256(&bytes);
        bytes
            .get_mut(digest_start..)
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
        let record = chain(expected, event)?;
        let mut bytes = [0u8; RECORD_BYTES];
        encode(&record, &mut bytes)?;
        file.write_all(&bytes)?;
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
        assert_eq!(data.len(), RECORD_BYTES * 3);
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
            let record = chain(state, numbered_event(index)).unwrap();
            let mut bytes = [0u8; RECORD_BYTES];
            encode(&record, &mut bytes).unwrap();
            expected_bytes.extend_from_slice(&bytes);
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
            expected_bytes[..RECORD_BYTES * 100]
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
        let cases: [(Vec<u8>, bool); 7] = [
            (data[..data.len() - 1].to_vec(), false),
            (data[..RECORD_BYTES * 2].to_vec(), false),
            (data[..RECORD_BYTES * 2 + 1].to_vec(), false),
            ([&data[..], &[0u8][..]].concat(), false),
            (
                [&data[..], &vec![0u8; RECORD_BYTES - 1][..]].concat(),
                false,
            ),
            ([&data[..], &vec![0u8; RECORD_BYTES][..]].concat(), false),
            ([&data[..], &data[..RECORD_BYTES]].concat(), false),
        ];
        for (index, (bytes, _)) in cases.iter().enumerate() {
            std::fs::write(&file, bytes).unwrap();
            let result = append(&file, checkpoint, next());
            match index {
                0 => assert!(matches!(
                    result,
                    Err(LogError::IncompleteRecord { sequence: 3 })
                )),
                1 => assert!(matches!(result, Err(LogError::Truncated { sequence: 3 }))),
                2 => assert!(matches!(
                    result,
                    Err(LogError::IncompleteRecord { sequence: 3 })
                )),
                3 | 4 => assert!(matches!(
                    result,
                    Err(LogError::IncompleteRecord { sequence: 4 })
                )),
                _ => assert!(matches!(result, Err(LogError::CheckpointMismatch))),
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
        let last = RECORD_BYTES * 2;
        let digest_byte = RECORD_BYTES * 3 - 1;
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
        let (head, last) = bytes.split_at_mut(RECORD_BYTES * 2);
        last.copy_from_slice(&head[RECORD_BYTES..RECORD_BYTES * 2]);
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
        // At the largest count the multiplication of its length overflows and the checkpoint is
        // refused as not matching any file; nothing wraps.
        let _ = std::fs::remove_file(&file);
        let result = append(&file, at(u64::MAX), numbered_event(1));
        assert!(
            matches!(result, Err(LogError::CheckpointMismatch)),
            "{result:?}"
        );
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
        let result = write_rolling_back(&mut handle, want, &mut |file| {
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
                last_ns: numbered_event(4).time_ns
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
        bytes[RECORD_BYTES + 40] ^= 1;
        std::fs::write(&file, &bytes).unwrap();
        let after = append(&file, checkpoint, numbered_event(3)).unwrap();
        assert_eq!(after.count, 4);
        assert_eq!(
            std::fs::metadata(&file).unwrap().len() as usize,
            RECORD_BYTES * 4
        );
        assert!(matches!(
            verify(&file, after),
            Err(LogError::BrokenRecord { sequence: 2, .. })
        ));
        assert!(matches!(
            read_records(&file, after, &mut |_| {}),
            Err(LogError::BrokenRecord { sequence: 2, .. })
        ));
        assert!(matches!(
            verify_file(&mut File::open(&file).unwrap(), after, &mut |_| {}),
            Err(LogError::BrokenRecord { sequence: 2, .. })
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
        assert_eq!(
            std::fs::metadata(&file).unwrap().len() as usize,
            RECORD_BYTES
        );

        std::fs::write(&file, b"").unwrap();
        append(&file, genesis, numbered_event(0)).unwrap();
        assert_eq!(
            std::fs::metadata(&file).unwrap().len() as usize,
            RECORD_BYTES
        );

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
        let mut gap = Gap::default();
        WRITE_FAILS.with(|flag| flag.set(true));
        CUT_FAILS.with(|flag| flag.set(true));
        let failed = append_receipt_resuming(&file, first, numbered_event(1), &mut gap);
        WRITE_FAILS.with(|flag| flag.set(false));
        CUT_FAILS.with(|flag| flag.set(false));
        assert!(matches!(failed, Err(LogError::Io(_))));
        assert!(std::fs::metadata(&file).unwrap().len() > RECORD_BYTES as u64);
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
        WRITE_FAILS.with(|flag| flag.set(true));
        let failed = append(&file, first, numbered_event(1));
        WRITE_FAILS.with(|flag| flag.set(false));
        assert!(matches!(failed, Err(LogError::Io(_))));
        assert_eq!(std::fs::metadata(&file).unwrap().len(), RECORD_BYTES as u64);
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
        let mut gap = Gap::default();
        gap.lose(5);
        WRITE_FAILS.with(|flag| flag.set(true));
        let failed = append_receipt_resuming(&file, first, numbered_event(1), &mut gap);
        WRITE_FAILS.with(|flag| flag.set(false));
        assert!(failed.is_err());
        // The failed write cut back to the checkpoint: neither the marker nor the entry stayed.
        assert_eq!(std::fs::metadata(&file).unwrap().len(), RECORD_BYTES as u64);
        assert_eq!(gap.lost(), 2);
        let (after, _) =
            append_receipt_resuming(&file, first, numbered_event(2), &mut gap).unwrap();
        assert_eq!(after.count, 3, "the entry, with the marker before it");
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
}
