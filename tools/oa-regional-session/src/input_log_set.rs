//! One log in several files (OA-REG-076). Shell.
//!
//! A log goes on in a new file before the first reaches its limit. The files are `<log>`,
//! `<log>.000001`, `<log>.000002` and so on, each with its evidence beside it, and are read as one
//! log: the sequence and the chain run on from one to the next.
//!
//! The next file is made first, with its whole header and under its own name, and then the old one
//! gets the record that says the log goes on in it ([`LogInput::GoesOn`]). So a reader that meets the
//! record looks once: a file is there whose header names the record, or it could not be made and the
//! old file goes on. The header of a file after the first is `OAINLOG3`, the adaptation, the number of
//! the file, whether the session is a training session, the sequence of its first record and the digest
//! of the record before that one.
//!
//! A log that begins from a state has the files before it in other folders, which [`FileSet`] names.

use crate::input_log::{done_evidence, framed_record, Applied, LogInput, RECORD_FRAME_BYTES};
use crate::input_log_codec::{CodecError, Dec, Enc};
use crate::input_log_file::{evidence_path, open_one, OneFile};
use crate::training::TRAINING_RECORD_KIND;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[path = "input_log_set_before.rs"]
mod before;
pub(crate) use before::{before_path, FileSet};

/// The record kind of [`LogInput::GoesOn`].
pub(crate) const KIND: u8 = 60;
/// The form of the record that says the log goes on in the next file, the one byte of its body.
const GOES_ON: u8 = 1;

/// The format name of a file after the first.
pub(crate) const NEXT_MAGIC: &[u8; 8] = b"OAINLOG3";
/// Bytes of the header of a file after the first.
pub(crate) const NEXT_HEADER_BYTES: usize = 8 + 32 + 4 + 1 + 8 + 32;

/// How the reason of a fault starts when the files of a log do not go together. It is never a torn end.
pub const FILES_REFUSED: &str = "the files of the log do not go together: ";
/// How the reason starts when a log ends in the record that it goes on and the file is not there.
pub const NEXT_NOT_THERE: &str = "truncated: the log goes on in a file that is not there";

/// What [`files_every`] was told.
static EVERY_NS: OnceLock<i64> = OnceLock::new();

/// Has each log of this process go on in a new file each `seconds` of its session rather than as its
/// writer would, and so take its states that often: for tests of a machine that begins at a state. Said
/// once, before the first log.
pub fn files_every(seconds: u32) {
    let _ = EVERY_NS.set(i64::from(seconds).saturating_mul(1_000_000_000));
}

/// What [`states_every`] was told.
static STATES_NS: OnceLock<i64> = OnceLock::new();
/// The seconds between two states inside a file where nothing was said.
pub const STATE_EVERY_S: u32 = 30;

/// Has each served log of this process take a state each `seconds` of its session between the
/// states its files begin with (OA-REG-156), 0 for none. Said once, before the first log.
pub fn states_every(seconds: u32) {
    let _ = STATES_NS.set(i64::from(seconds).saturating_mul(1_000_000_000));
}

/// The nanoseconds between two states inside a file, 0 for none.
pub(crate) fn states_every_ns() -> i64 {
    let unsaid = i64::from(STATE_EVERY_S).saturating_mul(1_000_000_000);
    STATES_NS.get().copied().unwrap_or(unsaid)
}

/// The nanoseconds [`files_every`] was told, if it was.
pub(crate) fn every_ns() -> Option<i64> {
    EVERY_NS.get().copied()
}

/// The name of file `number` of the log at `log`, whose first file, number 0, is `log` itself.
pub fn numbered(log: &Path, number: u32) -> PathBuf {
    if number == 0 {
        return log.to_owned();
    }
    let mut name = log.as_os_str().to_owned();
    name.push(format!(".{number:06}"));
    PathBuf::from(name)
}

pub(crate) fn encode(enc: &mut Enc) -> u8 {
    enc.u8(GOES_ON);
    KIND
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<LogInput, CodecError> {
    match dec.u8()? {
        GOES_ON => Ok(LogInput::GoesOn),
        _ => Err(CodecError::BadValue("log file")),
    }
}

/// The session is not touched: the record is about the log. It names no file, as a second engine that
/// writes the same records to a log of its own may have made another number of files.
pub(crate) fn apply() -> Applied {
    done_evidence(Ok("log goes on".to_owned()))
}

/// The digest of the record at `sequence`, after one of digest `previous`, that says the log goes on.
pub(crate) fn goes_on_digest(sequence: u64, previous: &[u8; 32]) -> [u8; 32] {
    let mut body = Enc::new();
    let kind = encode(&mut body);
    framed_record(sequence, kind, &body.bytes, previous).1
}

/// Where the next file goes on, when `record` is the whole record that the log goes on: the sequence
/// after its own, and its digest.
pub(crate) fn goes_on_record(record: &[u8]) -> Option<(u64, [u8; 32])> {
    let sequence = u64::from_le_bytes(record.get(..8)?.try_into().ok()?);
    let (signed, digest) = record.split_at_checked(record.len().checked_sub(32)?)?;
    let previous = signed
        .get(signed.len().checked_sub(32)?..)?
        .try_into()
        .ok()?;
    let digest: [u8; 32] = digest.try_into().ok()?;
    (goes_on_digest(sequence, previous) == digest).then_some((sequence.saturating_add(1), digest))
}

/// Whether `record` is the first record of the log of a training session.
pub(crate) fn is_training_record(record: &[u8]) -> bool {
    record.len() == RECORD_FRAME_BYTES && record.get(8) == Some(&TRAINING_RECORD_KIND)
}

/// What the header of a file after the first says beside the format and the adaptation.
// A7.2: cold struct, size guard waived; one per file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NextHeader {
    pub(crate) file: u32,
    pub(crate) training: bool,
    /// The sequence of the file's first record.
    pub(crate) sequence: u64,
    /// The digest of the record before it.
    pub(crate) previous: [u8; 32],
}

impl NextHeader {
    /// How long [`NextHeader::bytes`] is.
    pub(crate) const LENGTH: u64 = (NEXT_MAGIC.len() + 32 + 4 + 1 + 8 + 32) as u64;

    pub(crate) fn bytes(&self, adaptation: &[u8; 32]) -> Vec<u8> {
        let mut enc = Enc::new();
        enc.raw(NEXT_MAGIC);
        enc.raw(adaptation);
        enc.u32(self.file);
        enc.bool(self.training);
        enc.u64(self.sequence);
        enc.raw(&self.previous);
        enc.bytes
    }

    /// `None` for bytes that are not the whole header of a file after the first of a log for
    /// `adaptation`.
    pub(crate) fn parse(head: &[u8], adaptation: &[u8; 32]) -> Option<Self> {
        let mut dec = Dec::new(head.strip_prefix(NEXT_MAGIC)?.strip_prefix(adaptation)?);
        let header = Self {
            file: dec.u32().ok()?,
            training: dec.bool().ok()?,
            sequence: dec.u64().ok()?,
            previous: dec.rest(32).ok()?.try_into().ok()?,
        };
        dec.finish().ok()?;
        Some(header)
    }
}

/// Where a reader gets the bytes of a log: one file, unless the source says that there is a next.
pub trait LogSource: Read {
    /// The first bytes of the file after the one being read, at most a header's; `None` when there is
    /// no such file. An error of kind `InvalidData` is a file missing before a later one.
    fn next_head(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    /// Goes on reading at the start of that file, its header.
    fn enter_next(&mut self) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// Where the files are that the log did not write itself, for a refusal that names them.
    fn elsewhere(&self) -> String {
        String::new()
    }
}

impl LogSource for &[u8] {}

/// The files of the log at one path, read from the first on. A file ends the read; the reader of the
/// log checks the next one against where it is and then goes to it.
// A7.2: cold struct, size guard waived; one per reader of a log.
pub struct LogFiles {
    files: FileSet,
    number: u32,
    current: OneFile,
    /// The file it began with.
    from: u32,
}

impl LogFiles {
    pub(crate) fn open(log: &Path) -> io::Result<Self> {
        Self::open_from(FileSet::of(log)?, 0)
    }

    /// The files from `number` on of the log `files` is of.
    pub(crate) fn open_from(files: FileSet, number: u32) -> io::Result<Self> {
        Ok(Self {
            current: open_at(&files, number)?,
            number,
            from: number,
            files,
        })
    }

    /// The bytes of every file it reads.
    pub(crate) fn total_bytes(&self) -> io::Result<u64> {
        let files = files_in(self.files.clone(), self.from);
        let sizes = files.map(|file| file.map(|(_, _, bytes)| bytes));
        sizes.sum()
    }
}

impl Read for LogFiles {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.current.read(buf)
    }
}

impl LogSource for LogFiles {
    fn next_head(&mut self) -> io::Result<Option<Vec<u8>>> {
        head_in(&self.files, self.number.saturating_add(1))
    }

    fn enter_next(&mut self) -> io::Result<()> {
        let next = self.number.saturating_add(1);
        self.current = open_at(&self.files, next)?;
        self.number = next;
        Ok(())
    }

    fn elsewhere(&self) -> String {
        self.files.elsewhere()
    }
}

/// File `number` of a log, open for a reader.
fn open_at(files: &FileSet, number: u32) -> io::Result<OneFile> {
    let opened = there(open_one(&files.file(number)))?;
    opened.ok_or_else(|| match files.missing(number) {
        Some(why) => why,
        None => io::Error::from(io::ErrorKind::NotFound),
    })
}

/// The first bytes of file `number` of a log, as [`LogSource::next_head`] gives them.
pub(crate) fn head_in(files: &FileSet, number: u32) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = there(open_one(&files.file(number)))? else {
        if let Some(why) = files.missing(number) {
            return Err(why);
        }
        if has_later_file(&files.log, number)? {
            let why = format!("file {number} is not there and a later one is");
            return Err(io::Error::new(io::ErrorKind::InvalidData, why));
        }
        return Ok(None);
    };
    let mut head = Vec::with_capacity(NEXT_HEADER_BYTES);
    file.take(NEXT_HEADER_BYTES as u64).read_to_end(&mut head)?;
    files.follows(number, &head)?;
    Ok(Some(head))
}

/// Every file of the log at `log`, open, with its name and its length, until a number is not there.
pub(crate) fn files_of(log: &Path) -> impl Iterator<Item = io::Result<(PathBuf, File, u64)>> + '_ {
    let (files, unread) = match FileSet::of(log) {
        Ok(files) => (Some(files), None),
        Err(error) => (None, Some(Err(error))),
    };
    unread
        .into_iter()
        .chain(files.into_iter().flat_map(|files| files_in(files, 0)))
}

fn files_in(files: FileSet, from: u32) -> impl Iterator<Item = io::Result<(PathBuf, File, u64)>> {
    (from..).map_while(move |number| {
        let path = files.file(number);
        match there(oa_sealed::open_regular(&path)) {
            Ok(None) => files.missing(number).map(Err),
            Ok(Some((file, bytes))) => Some(Ok((path, file, bytes))),
            Err(error) => Some(Err(error)),
        }
    })
}

/// Whether the folder of `log` has a file of it with a number above `number`.
pub(crate) fn has_later_file(log: &Path, number: u32) -> io::Result<bool> {
    oa_sealed::refuse(log).map_err(io::Error::other)?;
    let folder = log.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or_else(|| Path::new("."));
    let first = log.file_name().unwrap_or_default().to_string_lossy();
    // seal-allow: names beside a log; opens nothing
    for entry in std::fs::read_dir(folder)? {
        let name = entry?.file_name();
        let digits = name.to_str().and_then(|name| {
            let digits = name.strip_prefix(&*first)?.strip_prefix('.')?;
            (digits.len() >= 6).then_some(digits)
        });
        if digits
            .and_then(|d| d.parse().ok())
            .is_some_and(|n: u32| n > number)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `None` for a file that is not there.
fn there<T>(opened: io::Result<T>) -> io::Result<Option<T>> {
    match opened {
        Ok(opened) => Ok(Some(opened)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The evidence files of a log, one after the other.
// A7.2: cold struct, size guard waived; one per comparison.
pub(crate) struct EvidenceFiles {
    /// The log the first is beside; `None` for a file that is not named as evidence is.
    files: Option<FileSet>,
    number: u32,
    current: OneFile,
}

impl EvidenceFiles {
    pub(crate) fn open(first: &Path) -> io::Result<Self> {
        let log = first.with_extension("");
        let files = (evidence_path(&log) == first).then(|| FileSet::of(&log));
        let files = files.transpose()?;
        let current = match &files {
            Some(files) => open_at_evidence(files, 0)?,
            None => open_one(first)?,
        };
        Ok(Self {
            current,
            files,
            number: 0,
        })
    }
}

impl Read for EvidenceFiles {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let read = self.current.read(buf)?;
            let at_end = read == 0 && !buf.is_empty();
            let Some(files) = self.files.as_ref().filter(|_| at_end) else {
                return Ok(read);
            };
            let next = self.number.saturating_add(1);
            let Some(file) = there(open_one(&evidence_path(&files.file(next))))? else {
                return files.missing(next).map_or(Ok(0), Err);
            };
            (self.current, self.number) = (file, next);
        }
    }
}

/// The evidence of file `number` of a log, open for a reader.
fn open_at_evidence(files: &FileSet, number: u32) -> io::Result<OneFile> {
    let opened = there(open_one(&evidence_path(&files.file(number))))?;
    opened.ok_or_else(|| match files.missing(number) {
        Some(why) => why,
        None => io::Error::from(io::ErrorKind::NotFound),
    })
}

#[cfg(test)]
#[path = "input_log_set_tests.rs"]
mod tests;
